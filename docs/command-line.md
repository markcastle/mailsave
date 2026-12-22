# Using the command line

`mailsave` is MailSave without the window. It is built on the same engine as the desktop app.

This page covers what works today: saving accounts, testing their connection, looking at their folders, backing an account up into an archive, restoring an archive into an account, and migrating one account into another through an archive. Everything up to and including backup only reads from the mail server. Restore and migrate write to the destination account, and there they only create folders and add messages. [STATUS.md](STATUS.md) says where things stand.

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

```sh
mailsave restore ~/Mail/Work.mailarc --to "New work" --dry-run
```

```sh
mailsave migrate "Work" "New work" --archive ~/Mail/Work.mailarc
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
| `needs attention` | Stopped by something only you can settle, such as a refused password, or a message that may or may not have reached the destination. `mailsave jobs resume` continues it |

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

## Restoring an archive

A restore puts the mail of an archive into an account. Three things are worth knowing before the first one:

- **The archive is only read, and the account it came from is not contacted.** An archive copied to another computer restores there, with the old server switched off.
- **At the destination MailSave only reads, creates folders and adds messages.** Nothing is deleted, moved or marked as read, ever, and no message MailSave did not add is changed. The program cannot send those commands to a destination. The one exception is [flag sync](#running-it-again-new-mail-and-flag-sync) on a rerun, which changes the flags of messages MailSave added itself and nothing else.
- **What is already there is not added again.** MailSave recognises a message by its content, not by its name or number. Run a restore twice and the second run adds nothing. If the archive holds the same message three times in a folder, the folder ends up with three.

```mermaid
flowchart LR
    A[(Archive<br/>read only)] --> P[Plan<br/>--dry-run stops here]
    D[(Destination<br/>account)] -. folders and counts .-> P
    P --> Q{Already there?<br/>compared by content}
    Q -- yes --> M[Recorded as found,<br/>left exactly as it is]
    Q -- no --> W[Note the intent,<br/>add it once]
    W --> V[Fetch it back<br/>and compare]
    V --> R[Report:<br/>exact or equivalent]
```

### Look first: a dry run

```sh
mailsave restore /tmp/Ivan.mailarc --to "Judy" --root "From Ivan" --dry-run
```

```text
A restore of "Ivan" (ivan on 127.0.0.1) from /tmp/Ivan.mailarc into "Judy".
Estimate: 5 messages in 4 folders, about 367 bytes. Already restored there by MailSave: 0. At most 5 will be added; messages found at the destination by their content are not added again.
  Sent -> From Ivan/Sent (by root): 0 messages (will be created)
  Drafts -> From Ivan/Drafts (by root): 0 messages (will be created)
  Projects -> From Ivan/Projects (by root): 1 message (will be created)
  INBOX -> From Ivan/INBOX (by root): 4 messages (will be created)
  Not included: Junk with 0 messages (it is the Junk folder; add --include-junk to restore it)
  Not included: Trash with 0 messages (it is the Trash; add --include-trash to restore it)
Note: The connection to the destination does not protect the password well.
Verification: Every added message is fetched back and compared: exact (the same bytes) where the server keeps them, otherwise equivalent (signature v1).
This was a dry run: the destination was only read. Nothing was created or added.
```

The numbers are an estimate: "at most 5" becomes fewer when messages turn out to be there already, which is only known by comparing them.

### The restore

The same command without `--dry-run` prints the plan, then does it:

```text
Job aca98bdf-4e7f-41dc-891e-3fe318bb7a09 is running.
Restoring: 4 of 4 folders done, 5 added (367 bytes), of about 5
The restore completed.
From /tmp/Ivan.mailarc into "Judy", in 0 s.
5 messages in scope: 5 added (367 bytes), 0 already restored earlier, 0 found already there and left as they are, 0 not restored, 0 with an unknown outcome.
  From Ivan/Sent (created): 0 in scope, 0 added, 0 already there, 0 not restored
  From Ivan/Drafts (created): 0 in scope, 0 added, 0 already there, 0 not restored
  From Ivan/Projects (created): 1 in scope, 1 added, 0 already there, 0 not restored
  From Ivan/INBOX (created): 4 in scope, 4 added, 0 already there, 0 not restored
Verification: All 5 added messages were fetched back and are exact copies (V4).
At the destination MailSave only read, created folders and added messages. Nothing was deleted or changed.
Note: the connection to the destination does not protect the password well.
```

### Where folders go

Left alone, each archived folder goes to the folder of the same name, and Sent, Drafts, Trash, Junk and Archive go to whatever the destination calls those. A destination that separates folder levels with `.` instead of `/` gets the names converted.

| Option | What it does |
|---|---|
| `--folder <name>` | Restore only this archived folder. May be given several times |
| `--root <name>` | Put everything under one new top-level folder, for example `--root "Restored Mail"` |
| `--map "Old=New"` | Send one archived folder (and the folders inside it) somewhere else. May be given several times |
| `--no-role-mapping` | Keep the names of Sent, Drafts and so on instead of using the destination's own folders for those roles |
| `--include-trash`, `--include-junk` | Also restore Trash, Junk. Left out by default |
| `--include-deleted` | Also restore messages that were marked as deleted when they were backed up. They arrive without that mark: MailSave never marks anything as deleted at a destination |
| `--only-present` | Restore only what was still on the source at the last backup, not everything the archive preserved |
| `--account <name>` | Which account of the archive to restore, for an archive that holds more than one |
| `--max-message-size <size>` | The largest message to handle (default 64M). A larger one is reported, never cut short |

Sometimes MailSave cannot decide where a folder goes, and it does not guess: two folders that would become one (`Work` and `work` on a server that ignores case, or names that look the same and are spelled with different Unicode characters), a name that contains the destination's separator, a folder whose parent cannot hold folders there. The restore then stops **before creating or adding anything**, exits with code 3, and names each problem with the `--map` that settles it. Giving two folders the same destination on purpose, with two `--map` rules, is a decision and is accepted.

### How well it was checked

After each message is added, MailSave fetches it back from the destination and compares it with the archive. The report says what that comparison found, per message, and never rounds up:

| The report says | It means |
|---|---|
| exact (V4) | The server returned the same bytes |
| equivalent (signature v1, V3) | The server changed the bytes. The headers that identify the message and every attachment's content are the same. Equivalent is not exact |
| checked by date and flags only (V2) | The message is there with the date and flags that were sent, and its content could not be compared |
| only acknowledged (V1) | The server said it took the message. Nothing more is known |

Some servers change what they are given. Dovecot, for example, keeps ordinary mail byte for byte and stores a different byte where a message contains a NUL; such a message comes back as "equivalent" and the report says so. "Fully verified" is only said when every added message reached exact or equivalent, nothing failed, nothing is uncertain and the flags and dates came back as they were sent.

### What can happen, and what MailSave does

| What happens | What MailSave does |
|---|---|
| The message is already in the destination folder | Recognises it by content, records that, and leaves it exactly as it is, including its flags |
| The destination refuses one message (too large, or it cannot take that message) | Reports that message with the reason and goes on. Exit code 1 |
| The destination is full | Stops: every further message would fail the same way. Exit code 3. Nothing that was added is removed |
| The connection drops while a message is being added | **Does not send it again on a guess.** It connects again, waits a moment and looks in the folder, above the last message that was there before. Found once: that is the upload, and it is not sent again (the report counts it as "found there after an upload whose answer was lost", exit code 1). Not found: it is sent once more. Still unknown (the server stays unreachable, the answer is lost a second time, or several look-alikes appeared): the job ends as "needs attention" (exit code 3), with that message listed under "Outcome unknown" |
| The server does not say where it put a new message | Looks at what arrived in the folder and compares by content. Exactly one match is taken; none or several is reported as uncertain, not guessed |
| A message file in the archive is damaged or missing | That message is reported as not restored. `mailsave verify` shows the same |
| Ctrl-C | Pauses after the message being added, which is finished and checked first. A second Ctrl-C does not wait for the check; a message that is on its way is still sent in full |
| MailSave or the computer stops in the middle | The job shows as `interrupted`. The message that was being added may or may not be there; nothing assumes either. Continuing looks first |

### Stopping and continuing

A restore that was paused, was interrupted or needs you can be continued:

```sh
mailsave jobs resume 9181399a
```

It is the same job with the plan it was started with, it asks for the destination's password like `restore` does, and at the end there is one report for the whole job. Before it adds anything it looks at what is already there:

```mermaid
flowchart TD
    S[Continue the job] --> E{For each message<br/>of the plan}
    E -- "recorded as added<br/>and still there" --> K[Counted, not sent.<br/>Checked now if the stop<br/>cut its check short]
    E -- "announced, outcome<br/>never recorded" --> L{Look in the folder<br/>by content}
    L -- there --> A[Taken as that upload,<br/>not sent again]
    L -- not there --> W[Added once]
    E -- "not started" --> W
```

You never have to resume. Running the same `mailsave restore` again makes a new plan and a new job and is just as safe: everything is found by content and nothing is added twice. `mailsave jobs cancel` ends a job for good; what it added stays in the account.

## Migrating one account into another

```sh
mailsave migrate "Old" "New" --archive ~/Mail/Old.mailarc
```

A migration is a backup of the source into the archive, then a restore of that archive into the destination. The source is only read. The archive is kept: it is your backup of the source, and it is why a migration that stops half way loses nothing.

Say how the mail should travel: `--archive` as here, or `--direct` ([without an archive](#migrating-without-an-archive)). MailSave does not choose a place for a copy of your whole mailbox; put the archive on a disk with room for it.

Passwords: at the keyboard you are asked for each. With `--password-stdin`, the source's password is the first line of standard input and the destination's the second.

This run moved a synthetic mailbox of 1,023 messages in 12 folders (with Unicode folder names, nested folders and messages up to 5 MiB) between two accounts on a local test server:

```text
Step 1 of 2: backing up the source into the archive.
Backing up "Frank" into /tmp/Frank.mailarc (a new archive).
Estimate: 1023 messages to fetch, about 10.1 MB, in 12 folders. Already in the archive: 0 messages.
...
The backup completed.
Checked: the 1023 messages this run stored read back exactly (SHA-256).
The archive is complete as of this run.
Step 2 of 2: restoring the archive into the destination.
Restoring "Frank" (frank on 127.0.0.1) from /tmp/Frank.mailarc into "Grace".
Estimate: 1023 messages in 12 folders, about 10.1 MB. Already restored there by MailSave: 0. At most 1023 will be added; messages found at the destination by their content are not added again.
...
The restore completed.
From /tmp/Frank.mailarc into "Grace", in 5 s.
1023 messages in scope: 1023 added (10.1 MB), 0 already restored earlier, 0 found already there and left as they are, 0 not restored, 0 with an unknown outcome.
  Archiv/Ärzte & Co (created): 30 in scope, 30 added, 0 already there, 0 not restored
  日本語 (created): 30 in scope, 30 added, 0 already there, 0 not restored
  Projects/2026/Q4 (created): 60 in scope, 60 added, 0 already there, 0 not restored
  INBOX: 611 in scope, 611 added, 0 already there, 0 not restored
  ...
Verification: All 1023 added messages were fetched back and are exact copies (V4).
At the destination MailSave only read, created folders and added messages. Nothing was deleted or changed.

The archive /tmp/Frank.mailarc is kept: it is your backup of "Frank". MailSave changed no DNS or MX record; mail that arrives at the source later is copied by running this command again.
```

`migrate` takes the same options as `restore` for choosing and mapping folders, and `--dry-run` shows the backup's plan and, when the archive already exists, the restore's plan too. That second plan is made from the archive as it is before the backup, so new mail and flag changes the backup would bring are not in its numbers yet.

### Running it again: new mail and flag sync

Mail keeps arriving at the old address until you point your domain at the new server. MailSave does not do that. Run the same `migrate` again afterwards, as often as you like:

- **Only new mail is copied.** What MailSave added before is known by its place at the destination; anything else is compared by content.
- **Flags follow the source, for messages MailSave added.** If you read, answer, flag or label a message at the old address after it was migrated, the rerun gives its copy the same state. This is called flag sync.
- **Your own mail and your own changes are left alone.** A message that was in the new account before MailSave came is never touched, even when the same message has other flags at the source. A message whose flags somebody changed in the new account since MailSave added it is skipped and counted. No message is ever marked as deleted, and a message deleted at the source stays in the new account.
- **A message that has gone from the new account is copied again**, and the plan says how many.

This rerun, against a local test server, found one new message and two messages whose flags had changed at the source:

```text
Step 2 of 2: restoring the archive into the destination.
Restoring "Laura" (laura on 127.0.0.1) from /tmp/demo/Laura.mailarc into "Mike".
Estimate: 5 messages in 4 folders, about 357 bytes. Already restored there by MailSave: 4. At most 1 will be added; messages found at the destination by their content are not added again.
Flag sync is on: 2 messages that MailSave added earlier have other flags in the archive now and will be updated, unless somebody changed them at the destination. Mail that was already there is never touched. --no-flag-sync turns this off.
  Work: 1 message (exists, 1 message there now)
  INBOX: 4 messages (exists, 3 messages there now)
  ...
The restore completed.
From /tmp/demo/Laura.mailarc into "Mike", in 0 s.
5 messages in scope: 1 added (65 bytes), 4 already restored earlier, 0 found already there and left as they are, 0 not restored, 0 with an unknown outcome.
Flag sync: 2 updated, 0 left alone because their flags were changed at the destination, 0 refused.
  Work: 1 in scope, 0 added, 1 already there, 0 not restored
  INBOX: 4 in scope, 1 added, 3 already there, 0 not restored
Verification: All 1 added messages were fetched back and are exact copies (V4).
At the destination MailSave only read, created folders, added messages and changed flags of messages it had added itself. Nothing was deleted, and no other message was changed.
```

| Option | What it does |
|---|---|
| `--no-flag-sync` | Never change a flag at the destination. For `migrate`, where flag sync is on unless you say this |
| `--sync-flags` | Sync flags in a plain `mailsave restore`, where it is off unless you say this |

How MailSave knows that "somebody changed them": it remembers the flags each message had at the destination when it last looked. If they are different now, it did not do that, so it keeps its hands off. A server that cannot store a label (a keyword) is not mistaken for a person: the report then says the message "did not keep all the flags" and the run ends with warnings.

The source is still only read. Flag sync writes to the destination, never to the source.

## Migrating without an archive

```sh
mailsave migrate "Old" "New" --direct
```

A direct migration keeps no archive. Use it when you have no disk with room for the whole mailbox, or do not want a copy of it on this computer. **No backup results**; if you want one, migrate through an archive instead.

The mail travels in rounds through a small temporary store under MailSave's own data folder:

```mermaid
flowchart LR
    S[(Old account)] -- "1. fetch until the<br/>store is full" --> P[/Temporary store<br/>2 GB at most/]
    P -- "2. deliver and<br/>check each message" --> D[(New account)]
    D -. "3. safely there?<br/>remove it here" .-> P
    P -- "4. next round" --> S
```

Everything else is as in a migration via archive, because the same two jobs do the work: the source is only read, nothing at the destination is deleted or changed, every added message is fetched back and compared, mail that is already there is found by its content and not added twice, and a rerun copies new mail and keeps flags current.

This run moved the same synthetic mailbox of 1,023 messages between two accounts on a local test server, through a store of 2 MB:

```text
Migrating "Nina" into "Peggy" directly. No archive is kept, so no backup results.
Round 1: fetching from the source, up to 2.0 MB at a time.
The source has 1023 messages to fetch, about 10.1 MB, in 12 folders.
...
Round 1: delivering to the destination.
...
Delivered and removed from this computer: 951 messages (2.0 MB).
Round 2: fetching from the source, up to 2.0 MB at a time.
...
Delivered and removed from this computer: 2 messages (1.0 MB).
The direct migration completed.
From "Nina" into "Peggy", in 4 rounds.
1023 messages in scope: 1023 added (10.1 MB), 0 already migrated earlier, 0 found already there and left as they are, 0 not migrated, 0 with an unknown outcome.
Of the added messages, 1023 were fetched back and are exactly the same, 0 are equivalent, 0 were checked by date and flags only and 0 are only acknowledged by the server.
The source was only read. At the destination MailSave only read, created folders, added messages and, where flag sync applies, changed flags of messages it had added itself. Nothing was deleted anywhere.
Nothing of the mail is left on this computer.
No archive was kept, so this migration is not a backup. MailSave changed no DNS or MX record; mail that arrives at the source later is copied by running this command again.
```

| Option | What it does |
|---|---|
| `--spool-size 500M` | The most mail held on this computer at once (default 2G). One message larger than this still passes: a round ends after the message that crosses the line |
| `--start-over` | Forget what earlier direct migrations between these two accounts fetched and look at everything again |
| `--dry-run` | Read the source and say how much there is. Nothing is created or added |

The options of `mailsave restore` that choose folders and where they go (`--folder`, `--map`, `--root`, `--include-trash` and so on) work here too.

What can happen, and what MailSave does:

| What happens | What MailSave does |
|---|---|
| You press Ctrl-C, the connection is lost, or the computer goes off | Run the same command again. Mail that was fetched and not delivered is still in the store and goes first. Nothing is fetched or added twice |
| The new mailbox is full | The migration stops and says so. No further round is fetched. Make room and run the command again |
| The new server refuses one message | The others go through. The refused message is named in the summary, stays in the store, and is tried again by every later run |
| This computer's disk is nearly full | Each round takes only what is free beyond a reserve of 256 MB. With less than one message's worth, the migration stops and says how much it needs |
| A migrated message is deleted in the new account later | A plain rerun cannot send it again, because no copy was kept, and says so. `--start-over` fetches everything again, finds what is there by content and adds only what is missing |

Each round is an ordinary backup job and an ordinary restore job, so `mailsave jobs list` shows them all and `mailsave report <job>` has the details of each. The summary the command prints adds them up.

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

`mailsave --json restore` prints one object with `job`, `plan` and `report`. The report's `totals` count `inScope`, `added`, `alreadyRestored` (by MailSave's own record of an earlier run), `matchedExisting` (found there by content), `failed`, `unresolved`, and how the added ones were checked: `verifiedExact`, `verifiedEquivalent`, `verifiedMetadata`, `acknowledgedOnly`. `verification` carries `lowestLevel`, `bytePreserving`, `fullyVerified` and a `summary`; `commands.withinDestinationRule` is true when only reading, `CREATE` and `APPEND` were sent. `mailsave --json migrate` puts the two halves under `backup` and `restore`.

`mailsave --json backup` prints nothing while it works and then one object with three parts: `job` (its `id`, `state` and, when it stopped, `errorCode` and `errorMessage`), `plan` (the estimate, the folders and the warnings) and `report` (described under "Jobs and reports" above). With `--dry-run` the object has `dryRun: true`, the `plan` and the `commands` the planning session sent. `verify` puts its findings under `verification` (`clean`, `missing`, `corrupt`, `messagesAffected`, and `problems` with each file's `path`), `jobs list` under `jobs`, `archives show` under `archive`.

Exit codes are the same for every command:

| Code | Meaning |
|---|---|
| 0 | It worked |
| 1 | It finished, with warnings worth reading (for example a folder that could not be counted, a message that could not be backed up, an archive that is incomplete) |
| 2 | It failed |
| 3 | It needs you: a password to enter, a certificate to look at, a security profile to choose, a paused or cancelled job to continue or leave, a folder mapping to decide, a restore to run again because one message's outcome is unknown |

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
