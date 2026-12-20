# Using the command line

`mailsave` is MailSave without the window. It is built on the same engine as the desktop app.

This page covers what works today: saving accounts, testing their connection, looking at their folders, and backing an account up into an archive. All of it only reads from the mail server. Restore and migration are not built yet; [STATUS.md](STATUS.md) says where things stand.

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

```sh
mailsave backup "Work" --archive ~/Mail/Work.mailarc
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

## Backing up

`mailsave backup <account> --archive <folder>` copies an account into an archive: a folder on your disk in which every message is an ordinary `.eml` file, with an index beside them. The mail server is only read. Nothing on it is changed, deleted or marked as read.

A new archive needs a name that ends in `.mailarc`. An archive is **not encrypted**: anyone who can read the folder can read the mail in it, so keep it on a disk you trust.

The examples here use a made-up user on a throwaway test server with no encryption, which is why they show the Plaintext warning. With a normal provider you will not see it.

### Look first: a dry run

`--dry-run` signs in, looks at the folders and tells you what a backup would do. It writes nothing, not even the archive folder.

```text
$ mailsave backup "Erin old server" --archive Erin.mailarc --dry-run
A backup of "Erin old server" into Erin.mailarc (a new archive).
Estimate: 30 messages to fetch, about 587.8 KB, in 5 folders. Already in the archive: 0 messages.
Free space on the archive's disk: 10.20 GB.
  Junk: 0 on the server, 0 to fetch (about 0 bytes)
  Trash: 0 on the server, 0 to fetch (about 0 bytes)
  Sent: 0 on the server, 0 to fetch (about 0 bytes)
  Drafts: 0 on the server, 0 to fetch (about 0 bytes)
  INBOX: 30 on the server, 30 to fetch (about 587.8 KB)
Note: This account uses the Plaintext profile. This connection is not encrypted. Your password and all of your mail cross the network in a form that anyone on the path can read. Use it only for a server with no working encryption, and change the account's password afterwards.
This was a dry run: the account was only read and nothing was written.
```

The numbers are estimates: the byte count is what the server announced, and mail can arrive or go before the backup runs.

### The first backup

```text
$ mailsave backup "Erin old server" --archive Erin.mailarc
Backing up "Erin old server" into Erin.mailarc (a new archive).
Estimate: 30 messages to fetch, about 587.8 KB, in 5 folders. Already in the archive: 0 messages.
Free space on the archive's disk: 10.20 GB.
Note: This account uses the Plaintext profile. This connection is not encrypted. [...]
Job eef61d35-ac90-4339-a514-942d1b57734d is running.
Copying: 1 of 5 folders done, 0 stored (0 bytes), about 30 to go
Copying: 2 of 5 folders done, 0 stored (0 bytes), about 30 to go
Copying: 3 of 5 folders done, 0 stored (0 bytes), about 30 to go
Copying: 4 of 5 folders done, 0 stored (0 bytes), about 30 to go
Copying: 5 of 5 folders done, 30 stored (587.8 KB)
Checking what was stored...
The backup completed.
Account "Erin old server" into Erin.mailarc, in 0 s.
Found 30 messages on the server: 30 stored (587.8 KB).
  Junk: 0 on the server, 0 stored (0 bytes)
  Trash: 0 on the server, 0 stored (0 bytes)
  Sent: 0 on the server, 0 stored (0 bytes)
  Drafts: 0 on the server, 0 stored (0 bytes)
  INBOX: 30 on the server, 30 stored (587.8 KB)
Checked: the 30 messages this run stored read back exactly (SHA-256).
The archive is complete as of this run.
Security profile [PLAINTEXT: not encrypted]; connection: not encrypted.
Commands sent to the server: AUTHENTICATE x2, NAMESPACE, LIST, EXAMINE x10, UID FETCH x36, LOGOUT x2 (all read-only; nothing on the server was changed).
Advice: This backup ran over a connection that does not protect the password well (Legacy TLS or Plaintext). Change this account's password when you no longer need the old server.
Job eef61d35-ac90-4339-a514-942d1b57734d.
```

The lines up to "Checking what was stored..." are progress and go to standard error; the report after them goes to standard output. In a terminal the progress is one line that updates in place, with the rate and the time left once those mean something. Every count in the report is a real count.

What it does, in order: makes a plan (the same as the dry run), then for each folder lists the messages, asks the archive which of them it already holds, fetches the rest one at a time and stores each one durably before going on, and at the end reads back what it stored and compares it with its SHA-256.

### Running it again

Run the same command whenever you like. Only what the archive does not hold is fetched.

```text
$ mailsave backup "Erin old server" --archive Erin.mailarc
Backing up "Erin old server" into Erin.mailarc.
Estimate: 0 messages to fetch, about 0 bytes, in 5 folders. Already in the archive: 30 messages.
[...]
The backup completed.
Account "Erin old server" into Erin.mailarc, in 0 s.
Found 30 messages on the server: 0 stored (0 bytes), 30 already in the archive.
  Junk: 0 on the server, 0 stored (0 bytes)
  Trash: 0 on the server, 0 stored (0 bytes)
  Sent: 0 on the server, 0 stored (0 bytes)
  Drafts: 0 on the server, 0 stored (0 bytes)
  INBOX: 30 on the server, 0 stored (0 bytes), 30 already in the archive
Checked: this run stored nothing new, so there was nothing to read back.
The archive is complete as of this run.
Security profile [PLAINTEXT: not encrypted]; connection: not encrypted.
Commands sent to the server: AUTHENTICATE x2, NAMESPACE, LIST, EXAMINE x10, UID FETCH x3, LOGOUT x2 (all read-only; nothing on the server was changed).
[...]
```

A rerun also brings the read, flagged and other marks of archived messages up to date. A message you have deleted on the server since is **kept** in the archive and marked as no longer on the server. An archive only grows.

### What can happen, and what MailSave does

| What happens | What MailSave does | Exit code |
|---|---|---|
| The connection drops in the middle of a message | Connects again, waits a little longer each time, and fetches that message again in full. Up to three retries per message | 0 if it then works |
| The server asks for less traffic | Slows down and carries on | 0 |
| One message cannot be fetched: larger than the limit, damaged on the server, refused | Reports it with the reason and its size, and backs up the rest. The next run tries it again | 1 |
| A message is deleted on the server between the plan and its fetch | Reports it as vanished | 1 |
| Mail arrives during the backup | It belongs to the next run. The report says how many were left | 0 |
| A folder cannot be opened, or the server renumbers it during the run | That folder is reported as failed; the others are backed up | 1 |
| The server cannot be reached any more | The backup stops and says so. What was stored is kept; run it again later | 2 |
| The password is refused, or the certificate changed | The backup stops; you have to act | 3 |
| The disk is full | The backup stops at once. What was stored is kept | 2 |
| The server marks a message as read although asked not to | The backup stops for that account after that one message and names it | 3 |

### Options

| Option | Meaning | If you leave it out |
|---|---|---|
| `--archive <folder>` | The archive to back up into | Required |
| `--folder <name>` | Back up only this mail folder. May be given several times | Every folder, including Trash and Junk |
| `--dry-run` | Show the plan and stop | A real backup |
| `--max-message-size <size>` | The largest message to fetch, such as `64M` or `200M`. A larger one is reported as failed with its size, never cut short. MailSave holds about twice this much in memory while it fetches a message of this size | `64M` |
| `--password-stdin` | Read the password from the first line of standard input | The credential store, or the keyboard |

### Stopping and continuing

**Ctrl-C** asks for a pause. MailSave finishes the message it is copying, closes the archive cleanly and exits with code 3. A second Ctrl-C does not wait for that message. Either way the archive is consistent: a message is in it completely or not at all.

```text
^C
Pausing after the message being copied. The archive stays consistent. Press Ctrl-C again to stop without waiting for that message.
The backup was paused. Continue it with: mailsave jobs resume 7c21b0aa
[the report of what was copied so far follows]
```

From another terminal the same is done with the job's ID, or just the first characters of it:

```sh
mailsave jobs pause 7c21b0aa
```

```sh
mailsave jobs resume 7c21b0aa
```

```sh
mailsave jobs cancel 7c21b0aa
```

`resume` continues a paused or interrupted job with the plan it had; it asks for the password like `backup` does. `cancel` ends a job for good. What it copied stays in the archive. You never have to resume: starting `mailsave backup` again does the same work, because it only fetches what is missing.

If MailSave is killed or the computer loses power in the middle of a backup, the archive still opens. `mailsave jobs list` shows the job as `interrupted`, and the next backup or `jobs resume` carries on. Nothing resumes by itself.

Only one job runs at a time, across the command line and the desktop app. A backup started while another is running says so and waits its turn; Ctrl-C while it waits cancels it.

## Checking an archive

`mailsave verify <archive>` reads every stored message and compares it with the SHA-256 it is stored under. It changes nothing.

```text
$ mailsave verify Erin.mailarc
Reading every stored message...
Erin.mailarc: all 30 stored messages are intact (every byte read and compared with its SHA-256).
```

Here is the same archive after one message file was altered by hand and another deleted:

```text
$ mailsave verify Erin.mailarc
Reading every stored message...
Erin.mailarc: 2 of 30 stored messages are damaged or missing; 2 archived messages cannot be restored exactly.
  CORRUPT: the file's content does not match its hash (its 20063 bytes hash to b90eaf58ffc9cd58235ce25fff0f2c35b1d503b5654ed54b4c9d167b17e3da5e)
    objects/06/06ff1d9f3c88c556a24e9855f408830baa1cedf62cb1a69df2b072079ad85e4e.eml (used by 1 message)
  MISSING: the file is not there
    objects/f2/f28bb7f2ed22d2a96e616ebb93a24d3f9c23a2621cf7ba075df36fd103f270e1.eml (used by 1 message)
Nothing was changed. MailSave does not repair an archive, and a later backup into this archive does not fetch these messages again. If the mail is still on the server, back the account up into a new archive to get a good copy; otherwise restore the files from a copy of this archive.
$ echo $?
2
```

| Exit code | Meaning |
|---|---|
| 0 | Every stored message is intact |
| 1 | Every stored message is intact, and there are leftovers worth knowing about: a complete message file the index does not know yet (left by a backup that was cut short; the next backup takes it up), or a file that does not belong to the archive |
| 2 | A message is missing or damaged, the index is damaged, or the folder is not an archive |

`mailsave verify <archive> --rebuild-index` first rebuilds the archive's index from its journals, for an archive whose `index.sqlite` is lost or damaged. The old index is kept beside the new one and no message file is touched.

## Jobs and reports

Every backup is a job. `mailsave jobs list` shows them, newest first, with the start of each job's ID:

```text
$ mailsave jobs list
4f5c4efe  completed                2026-12-19T23:42:21Z  Erin old server -> /home/erin/Erin.mailarc
```

A job is in one of these states:

| State | Meaning |
|---|---|
| `planning`, `queued`, `running`, `verifying` | Being worked on. `queued` means another job is running |
| `completed` | Finished with nothing to report |
| `completed with warnings` | Finished; some messages failed, vanished or a folder was not read in full. The report says which |
| `failed` | Stopped by an error. Start a backup again; what was stored is kept |
| `paused` | Paused by you. `mailsave jobs resume` continues it |
| `cancelled` | Stopped by you for good |
| `interrupted` | MailSave ended while it was running. `mailsave jobs resume` continues it |
| `needs attention` | Stopped by something only you can settle, such as a refused password |

`mailsave jobs show <job>` adds the plan and the folders. `mailsave report <job>` prints the job's report, the same text a backup ends with. For another program, ask for it as JSON or CSV:

```text
$ mailsave report 4f5c4efe --format csv
record,folder,state,discovered,stored,already_present,rebound,flags_updated,vanished,failed,skipped,bytes_stored,uid,code,detail
summary,,completed,30,30,0,0,0,0,0,0,601930,,,
folder,Junk,completed,0,0,0,0,0,0,0,0,0,,,
folder,Trash,completed,0,0,0,0,0,0,0,0,0,,,
folder,Sent,completed,0,0,0,0,0,0,0,0,0,,,
folder,Drafts,completed,0,0,0,0,0,0,0,0,0,,,
folder,INBOX,completed,30,30,0,0,0,0,0,0,601930,,,
```

After the folder rows the CSV has one `failed` or `vanished` row per message that was not stored, with its UID, a code and the reason.

```text
$ mailsave report 4f5c4efe --format json
{
  "reportVersion": 1,
  "jobId": "4f5c4efe-fcf6-425c-90d4-717f2cac44ab",
  "outcome": "completed",
  "account": { "id": "60ee07d7-...", "name": "Erin old server", "host": "127.0.0.1", "port": 11143, "username": "erin", "securityProfile": "plaintext" },
  "archivePath": "/home/erin/Erin.mailarc",
  "startedAt": "2026-12-19T23:42:21Z",
  "finishedAt": "2026-12-19T23:42:22Z",
  "securityProfile": "plaintext",
  "security": { "profile": "plaintext", "transport": "plaintext", "encrypted": false, "tlsVersion": null, "cipherSuite": null },
  "weakSecurity": true,
  "recommendations": ["This backup ran over a connection that does not protect the password well (Legacy TLS or Plaintext). Change this account's password when you no longer need the old server."],
  "totals": { "discovered": 30, "stored": 30, "alreadyPresent": 0, "rebound": 0, "flagsUpdated": 0, "vanished": 0, "failed": 0, "skipped": 0, "bytesStored": 601930 },
  "folders": [ { "displayName": "INBOX", "state": "completed", "counts": { "discovered": 30, "stored": 30 }, "readStateCheck": "passed", "error": null } ],
  "failures": [],
  "vanished": [],
  "quirks": [],
  "commands": { "readOnly": true, "violations": [], "sent": [ { "command": "UID FETCH", "count": 36 } ] },
  "connection": { "connections": 1, "retries": 0, "throttled": 0, "keepalives": 0 },
  "verification": { "level": "exact", "scope": "this_run", "messagesChecked": 30, "messagesIntact": 30, "problems": [], "inventoryComplete": true },
  "archiveComplete": true,
  "warnings": [],
  "error": null
}
```

(Shortened to be readable; `folders` has one entry per folder, each with all its counts.)

What the report's words mean:

| Field | Meaning |
|---|---|
| `discovered` | Messages the server listed |
| `stored` | New messages this run stored |
| `alreadyPresent` | Messages the archive already had |
| `rebound` | Messages matched to their archived copy by content, after the server renumbered a folder |
| `flagsUpdated` | Archived messages whose read, flagged and other marks were brought up to date |
| `vanished` | Messages that were there when the plan was made and gone when they were fetched |
| `failed` | Messages that could not be fetched or stored; each is in `failures` with a `code` and a `reason` |
| `skipped` | Messages left for the next run, such as mail that arrived during the backup |
| `verification.level` | `exact`: every message this run stored was read back and its SHA-256 compared. Never more than was really checked |
| `archiveComplete` | Whether the archive's latest run read every folder in full |
| `commands` | Every command sent to the server, by name, and whether all of them were read-only |

## What an archive holds

```text
$ mailsave archives show Erin.mailarc
Archive Erin.mailarc
30 distinct messages stored, 587.8 KB on disk. Created 2026-12-19T23:42:21Z. Format version 1.
An archive is not encrypted: anyone who can read this folder can read the mail in it.
Account "Erin old server" (erin at 127.0.0.1:11143): complete as of its last run
  Last run: number 1 of 1, started 2026-12-19T23:42:21Z, completed; it stored 30 messages (587.8 KB).
  Junk: 0 messages (0 bytes)
  Trash: 0 messages (0 bytes)
  Sent: 0 messages (0 bytes)
  Drafts: 0 messages (0 bytes)
  INBOX: 30 messages (587.8 KB)
```

This works on any archive folder, also one copied from another computer, without the account it came from. An archive whose last run was cut short says `INCOMPLETE`, and the command exits with code 1: everything in it is real and usable, but the last run did not get through the whole mailbox. It becomes complete again when a backup finishes.

`mailsave archives list` lists the archives your backups on this computer have written to.

Copy an archive only while no backup is writing to it. [ARCHIVE_FORMAT.md](ARCHIVE_FORMAT.md) describes what is inside.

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

`mailsave --json backup` prints nothing while it works and then one object with three parts: `job` (its `id`, `state` and, when it stopped, `errorCode` and `errorMessage`), `plan` (the estimate, the folders and the warnings) and `report` (described under "Jobs and reports" above). With `--dry-run` the object has `dryRun: true`, the `plan` and the `commands` the planning session sent. `verify` puts its findings under `verification` (`clean`, `missing`, `corrupt`, `messagesAffected`, and `problems` with each file's `path`), `jobs list` under `jobs`, `archives show` under `archive`.

Exit codes are the same for every command:

| Code | Meaning |
|---|---|
| 0 | It worked |
| 1 | It finished, with warnings worth reading (for example a folder that could not be counted, a message that could not be backed up, an archive that is incomplete) |
| 2 | It failed |
| 3 | It needs you: a password to enter, a certificate to look at, a security profile to choose, a paused or cancelled job to continue or leave |

## Where MailSave keeps its data

Accounts, settings and the list of jobs are in one folder, shared with the desktop app: an account added in one is there in the other. Your mail is not in it: that is in the archives, wherever you put them.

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
