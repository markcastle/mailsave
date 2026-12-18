# The `mailarc` archive format, version 1

This document is normative. It describes everything an archive contains, precisely enough that a person with this document, `sqlite3` and `sha256sum` can read an archive, check it and get every message out of it without the application that wrote it.

It ships with every release (specification AF-4). If the software and this document disagree, that is a bug in one of them: please report it.

The format carries no product name, on purpose. Renaming the application never changes saved data.

## 1. What an archive is

An archive is an ordinary directory whose name ends in `.mailarc`. It is not a container file. Inside it:

- every distinct message is one plain `.eml` file holding exactly the bytes that were fetched from the mail server, named after the SHA-256 of those bytes;
- `index.sqlite` records which message is in which folder, with its dates, flags and where it came from;
- `journal/` holds a plain-text log of every backup run, from which the index can be rebuilt;
- `manifest.json` identifies the directory as an archive and states the format version.

There is no compression and no encryption in version 1.

**An archive is sensitive plaintext.** Anyone who can read the directory can read all the mail in it. Keep it on an encrypted volume (BitLocker, FileVault, LUKS, VeraCrypt) if the device could be lost or shared.

## 2. Directory layout

```text
Family.mailarc/
  manifest.json                 identity and format version; written once, never changed
  index.sqlite                  the index (SQLite 3 database)
  writer.lock                   empty file used to allow only one writer at a time
  objects/
    84/
      84dc8a6e08a677a96ab4a285271ffdafae810aebca772f8b60d2450571c18a69.eml
    16/
      16367aacb67a4a017c8da8ab95682ccb390863780f7114dda0a0e0c55644c7c4.eml
  journal/
    b091aee9-d215-4479-8df4-aaf6819f1f45.jsonl      one file per backup run
  .tmp/                         unfinished writes; normally empty
```

While an archive is open for writing, SQLite keeps two more files next to the index: `index.sqlite-wal` and `index.sqlite-shm`. They disappear when the archive is closed. **If they exist, the archive is open or was not closed cleanly, and must not be copied** (section 11).

After an index rebuild (section 9) there may also be files named `index.sqlite.replaced-<time>`. These are earlier indexes that were set aside. They are not used and may be deleted by the owner once the rebuilt archive has been verified.

Every path inside an archive is relative, and is derived only from a constant, a SHA-256 hash or a UUID. Nothing from a message, a folder name or a server ever becomes part of a path. An archive can therefore be moved freely between Windows, macOS and Linux and between case-sensitive and case-insensitive file systems: all names are lowercase ASCII.

```mermaid
erDiagram
    MANIFEST ||--|| ARCHIVE_META : "same archive_id"
    ARCHIVED_ACCOUNTS ||--o{ FOLDERS : has
    ARCHIVED_ACCOUNTS ||--o{ BACKUP_RUNS : "was backed up by"
    FOLDERS ||--o{ MESSAGES : contains
    OBJECTS ||--o{ MESSAGES : "bytes of"
    MESSAGES ||--o{ SOURCE_OBSERVATIONS : "was seen as"
    BACKUP_RUNS ||--o{ BACKUP_RUN_FOLDERS : scanned
    FOLDERS ||--o{ BACKUP_RUN_FOLDERS : "was scanned in"
    BACKUP_RUNS ||--o{ MESSAGES : "first stored"
    BACKUP_RUNS ||--|| JOURNAL_FILE : "journal/<run id>.jsonl"
    OBJECTS ||--|| EML_FILE : "objects/ab/<hash>.eml"

    MESSAGES {
        integer local_uid "stable, per folder"
        text object_hash "SHA-256 of the bytes"
        integer source_epoch "server UIDVALIDITY"
        integer source_uid "server UID"
    }
    OBJECTS {
        text hash "64 lowercase hex"
        integer byte_length
    }
```

The three identities of a message are kept apart everywhere in the format:

| Identity | What it answers | Where it lives |
|---|---|---|
| Content | What are the bytes? | `objects.hash`, and the `.eml` file name |
| Source occurrence | Where was it on the mail server? | `source_epoch` and `source_uid`, within a folder |
| Archive occurrence | Where is it in this archive? | `messages.local_uid`, within a folder |

A Message-ID, a date, a size or a subject is never used as an identity.

## 3. `manifest.json`

A small UTF-8 JSON file, written when the archive is created and never modified.

```json
{
  "format": "mailarc",
  "format_version": 1,
  "archive_id": "2e5d339f-48f9-4c09-aeb0-fd67210b034e",
  "created_at": "2026-12-18T16:00:00Z",
  "hash_algorithm": "sha-256",
  "object_layout": "objects/{first2}/{hash}.eml"
}
```

| Field | Type | Meaning |
|---|---|---|
| `format` | string | Always `mailarc`. |
| `format_version` | integer, 1 or more | The version of this format. This document describes version 1. |
| `archive_id` | string | A UUID in lowercase hyphenated form. Identifies this archive. `index.sqlite` and every journal repeat it. |
| `created_at` | string | When the archive was created, UTC, in the form `YYYY-MM-DDTHH:MM:SSZ`. |
| `hash_algorithm` | string | Always `sha-256`. |
| `object_layout` | string | Always `objects/{first2}/{hash}.eml`. It documents the layout; it is not a setting. |

Rules for readers:

- A manifest larger than 65,536 bytes is refused.
- Unknown fields are ignored.
- Any other value of `format`, `hash_algorithm` or `object_layout` means the directory is refused. In particular `object_layout` is compared with the constant and is never used to build a path.
- A `format_version` higher than the reader supports may be opened read-only at most, and is never written (section 10).
- The manifest contains no credentials and no account details.

## 4. Objects: the message files

For a message whose bytes have the SHA-256 digest `H` (64 lowercase hexadecimal digits), the file is:

```text
objects/<first two digits of H>/<H>.eml
```

- The file contains exactly the bytes received from the server. Nothing is added, removed or normalised: line endings, NUL bytes, 8-bit headers, a missing final newline and invalid UTF-8 are all preserved.
- A file is written once and never modified afterwards.
- A message that occurs several times (in several folders, or twice in one folder, or in several accounts) is stored as one file. Each occurrence has its own row in `messages`.
- Deduplication is within one archive only.
- No file under `objects/` is ever deleted by the application.

Because the name is the hash of the content, any object can be checked with standard tools (section 8).

### How an object is written

```mermaid
flowchart TD
    A[Fetch message bytes] --> B[Write to a new file in .tmp, hashing while writing]
    B --> C[Flush and sync the file]
    C --> D{objects/ab/hash.eml exists?}
    D -- no --> E[Give the temporary file its final name, atomically, never replacing a file]
    E --> F[Sync the directory]
    D -- yes --> G[Read the existing file and check its hash]
    G -- matches --> H[Reuse it, remove the temporary file]
    G -- differs --> X[Stop with an error. The existing file is left untouched]
    F --> I[One index transaction: object row, message row, source observation, journal line]
    H --> I
```

A file only ever appears under `objects/` after it is complete and synced, so a file there never has partial content. What an interruption leaves behind:

| Interrupted | Left on disk | Effect |
|---|---|---|
| While writing the temporary file | A partial file in `.tmp/` | None. Files in `.tmp/` are not part of the archive and may be deleted by the owner while the archive is closed. |
| After the object got its final name, before the index transaction | A complete object that no row refers to: an **orphan** | None. Verification lists it. If the same message is stored again, the file is checked and adopted. |
| During the index transaction | As above, and possibly one journal line the index does not reflect | SQLite rolls the transaction back. See "void lines" in section 7. |

## 5. `index.sqlite`

A SQLite 3 database. Tables are declared `STRICT`, which needs SQLite 3.37 (released November 2021) or later to open.

`index.sqlite` is authoritative for everything that can change: folder membership, flags, presence on the source, run history. The archive is fully interpretable without any other database.

### Conventions

- Timestamps are UTC text of the exact form `YYYY-MM-DDTHH:MM:SSZ` (20 characters, one-second resolution). They sort correctly as strings.
- Identifiers of accounts, runs and the archive are UUIDs as lowercase hyphenated text.
- Hashes are 64 lowercase hexadecimal digits.
- Booleans are the integers 0 and 1.
- Lists of flags or attributes are text, the items separated by single spaces, in ascending byte order, without duplicates. An item never contains a space. An empty list is the empty string.
- The schema version is `PRAGMA user_version`, repeated in `archive_meta.schema_version`.
- The format defines no triggers and no views. A reader refuses an index that contains any.
- The database contains no credentials.

### Schema, version 1

```sql
CREATE TABLE archive_meta (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    archive_id      TEXT    NOT NULL,
    schema_version  INTEGER NOT NULL,
    created_at      TEXT    NOT NULL
) STRICT;

CREATE TABLE archived_accounts (
    id               TEXT    PRIMARY KEY,
    label            TEXT    NOT NULL,
    source_host      TEXT    NOT NULL,
    source_port      INTEGER NOT NULL CHECK (source_port BETWEEN 0 AND 65535),
    source_username  TEXT    NOT NULL,
    created_at       TEXT    NOT NULL
) STRICT;

CREATE TABLE folders (
    id                 INTEGER PRIMARY KEY,
    account_id         TEXT    NOT NULL REFERENCES archived_accounts (id),
    wire_name          BLOB    NOT NULL,
    display_name       TEXT    NOT NULL,
    delimiter          TEXT,
    attributes         TEXT    NOT NULL,
    special_use        TEXT,
    local_uidvalidity  INTEGER NOT NULL CHECK (local_uidvalidity BETWEEN 1 AND 4294967295),
    next_local_uid     INTEGER NOT NULL CHECK (next_local_uid BETWEEN 1 AND 4294967296),
    created_at         TEXT    NOT NULL,
    UNIQUE (account_id, wire_name)
) STRICT;

CREATE TABLE objects (
    hash         TEXT    PRIMARY KEY CHECK (length(hash) = 64 AND hash NOT GLOB '*[^0-9a-f]*'),
    byte_length  INTEGER NOT NULL CHECK (byte_length >= 0),
    created_at   TEXT    NOT NULL
) STRICT;

CREATE TABLE messages (
    id                    INTEGER PRIMARY KEY,
    folder_id             INTEGER NOT NULL REFERENCES folders (id),
    object_hash           TEXT    NOT NULL REFERENCES objects (hash),
    local_uid             INTEGER NOT NULL CHECK (local_uid BETWEEN 1 AND 4294967295),
    source_epoch          INTEGER NOT NULL CHECK (source_epoch BETWEEN 0 AND 4294967295),
    source_uid            INTEGER NOT NULL CHECK (source_uid BETWEEN 1 AND 4294967295),
    internal_date         TEXT    NOT NULL,
    internal_date_origin  TEXT    NOT NULL CHECK (internal_date_origin IN ('server', 'date_header', 'fetch_time')),
    flags                 TEXT    NOT NULL,
    message_id_hint       TEXT,
    first_seen_at         TEXT    NOT NULL,
    last_seen_at          TEXT    NOT NULL,
    source_presence       TEXT    NOT NULL CHECK (source_presence IN ('present', 'absent')),
    stored_by_run         TEXT    NOT NULL REFERENCES backup_runs (id),
    UNIQUE (folder_id, local_uid)
) STRICT;

CREATE INDEX messages_by_object ON messages (object_hash);
CREATE INDEX messages_by_run ON messages (stored_by_run, folder_id);

CREATE TABLE source_observations (
    folder_id     INTEGER NOT NULL REFERENCES folders (id),
    source_epoch  INTEGER NOT NULL CHECK (source_epoch BETWEEN 0 AND 4294967295),
    source_uid    INTEGER NOT NULL CHECK (source_uid BETWEEN 1 AND 4294967295),
    message_id    INTEGER NOT NULL REFERENCES messages (id),
    observed_at   TEXT    NOT NULL,
    PRIMARY KEY (folder_id, source_epoch, source_uid)
) STRICT;

CREATE INDEX source_observations_by_message ON source_observations (message_id);

CREATE TABLE backup_runs (
    id                  TEXT    PRIMARY KEY,
    sequence            INTEGER NOT NULL UNIQUE CHECK (sequence >= 1),
    account_id          TEXT    NOT NULL REFERENCES archived_accounts (id),
    started_at          TEXT    NOT NULL,
    finished_at         TEXT,
    scope               TEXT    NOT NULL CHECK (scope IN ('all_selectable', 'selected_folders')),
    status              TEXT    NOT NULL CHECK (status IN
                            ('running', 'completed', 'completed_with_warnings', 'failed', 'cancelled', 'interrupted')),
    inventory_complete  INTEGER NOT NULL DEFAULT 0 CHECK (inventory_complete IN (0, 1)),
    messages_stored     INTEGER NOT NULL DEFAULT 0,
    bytes_stored        INTEGER NOT NULL DEFAULT 0,
    messages_present    INTEGER NOT NULL DEFAULT 0,
    messages_absent     INTEGER NOT NULL DEFAULT 0,
    messages_failed     INTEGER NOT NULL DEFAULT 0,
    warnings            TEXT    NOT NULL DEFAULT '[]',
    security_profile    TEXT    NOT NULL
) STRICT;

CREATE TABLE backup_run_folders (
    run_id            TEXT    NOT NULL REFERENCES backup_runs (id),
    folder_id         INTEGER NOT NULL REFERENCES folders (id),
    captured_epoch    INTEGER NOT NULL CHECK (captured_epoch BETWEEN 0 AND 4294967295),
    uid_count         INTEGER NOT NULL DEFAULT 0,
    lowest_uid        INTEGER,
    highest_uid       INTEGER,
    status            TEXT    NOT NULL CHECK (status IN ('scanning', 'completed', 'failed', 'interrupted')),
    messages_stored   INTEGER NOT NULL DEFAULT 0,
    bytes_stored      INTEGER NOT NULL DEFAULT 0,
    messages_present  INTEGER NOT NULL DEFAULT 0,
    messages_absent   INTEGER NOT NULL DEFAULT 0,
    messages_failed   INTEGER NOT NULL DEFAULT 0,
    error             TEXT,
    PRIMARY KEY (run_id, folder_id)
) STRICT;
```

### What the columns mean

**`archive_meta`**: exactly one row.

| Column | Meaning |
|---|---|
| `archive_id` | Must equal `archive_id` in `manifest.json`. A mismatch means the files of two archives were mixed, and the archive is refused. |
| `schema_version` | The schema version, equal to `PRAGMA user_version`. |
| `created_at` | When the archive was created. |

**`archived_accounts`**: one row per mail account that was backed up into this archive. No secrets.

| Column | Meaning |
|---|---|
| `id` | The account's UUID. |
| `label` | The account's display name as last used. |
| `source_host`, `source_port`, `source_username` | The endpoint and login the mail was fetched from, as last used. |
| `created_at` | When the account was first backed up into this archive. |

**`folders`**: one row per mail folder of an account.

| Column | Meaning |
|---|---|
| `account_id` | The account the folder belongs to. |
| `wire_name` | The folder's name exactly as the server sent it, as bytes. This, with the account, is the folder's identity. It may be modified UTF-7, UTF-8 or raw 8-bit text from an old server. |
| `display_name` | A name for people. It may be a lossy decoding of `wire_name`. |
| `delimiter` | The server's hierarchy delimiter, one character, or NULL. |
| `attributes` | The folder's attributes as last observed, for example `\HasNoChildren \Noselect`. |
| `special_use` | The folder's role if the server declared one: `all`, `archive`, `drafts`, `flagged`, `junk`, `sent` or `trash`. Otherwise NULL. |
| `local_uidvalidity` | The archive's own UIDVALIDITY for the folder. Chosen when the folder is first stored, never changed, and unrelated to the server's. |
| `next_local_uid` | The local UID the next new occurrence will receive. The value 4294967296 means every UID has been used and the folder accepts no new occurrences. |
| `created_at` | When the folder was first stored. |

**`objects`**: one row per message file.

| Column | Meaning |
|---|---|
| `hash` | SHA-256 of the file's bytes. The file is `objects/<first two digits>/<hash>.eml`. |
| `byte_length` | The file's size in bytes. |
| `created_at` | When the object was first recorded. |

Rows of `objects` are never changed or removed.

**`messages`**: one row per occurrence of a message in a folder.

| Column | Meaning |
|---|---|
| `folder_id` | The folder. |
| `object_hash` | The message's bytes. |
| `local_uid` | The occurrence's UID in this archive. Starts at 1 in each folder, only increases, is never reused and never changes. |
| `source_epoch`, `source_uid` | The server's UIDVALIDITY and UID where the occurrence was most recently seen. `source_epoch` is stored as the server sent it and may be 0 on non-conforming servers. |
| `internal_date` | The message's internal date as a UTC instant. The server's original time zone offset is not kept. |
| `internal_date_origin` | Where that date came from: `server` (the server's INTERNALDATE), `date_header` (the message's Date header, when the server gave no usable date) or `fetch_time` (the time of the fetch, when nothing better existed). |
| `flags` | The flags and keywords as last observed, for example `\Flagged \Seen`. Stored exactly as the server spelled them, including `\Deleted` and `\Recent` if present. |
| `message_id_hint` | The Message-ID header if one was read. A search hint only. May be NULL, and may be the same on different messages. |
| `first_seen_at` | When the occurrence was first stored. |
| `last_seen_at` | When it was last stored, re-bound or confirmed by a completed scan of its folder. |
| `source_presence` | `present` or `absent`. See "Presence" below. |
| `stored_by_run` | The backup run that first stored this occurrence. |

**`source_observations`**: every source identity an occurrence has ever had.

| Column | Meaning |
|---|---|
| `folder_id`, `source_epoch`, `source_uid` | A source identity. Unique. |
| `message_id` | The occurrence (`messages.id`) that was observed there. |
| `observed_at` | When. |

Normally an occurrence has one observation. After the server changes a folder's UIDVALIDITY it gains a second one (see "Epoch changes"). A backup uses this table to decide which UIDs it already has.

**`backup_runs`**: one row per backup run.

| Column | Meaning |
|---|---|
| `id` | The run's UUID. Its journal is `journal/<id>.jsonl`. |
| `sequence` | 1 for the first run of the archive, 2 for the next, and so on. Runs never overlap. |
| `account_id` | The account that was backed up. |
| `started_at`, `finished_at` | `finished_at` is NULL for a run that never ended. |
| `scope` | `all_selectable` (every selectable folder) or `selected_folders`. |
| `status` | `running`, `completed`, `completed_with_warnings`, `failed`, `cancelled` or `interrupted`. |
| `inventory_complete` | 1 only if every folder in scope was scanned to completion. |
| `messages_stored`, `bytes_stored`, `messages_present`, `messages_absent`, `messages_failed` | The sums of the run's rows in `backup_run_folders`. Filled in when the run ends or is found interrupted. |
| `warnings` | A JSON array of strings. |
| `security_profile` | The connection security profile used: `strict`, `pinned`, `legacy_tls`, `legacy_tls_pinned` or `plaintext`. |

A run is `running` only while a writer has the archive open. `interrupted` means the process ended, or the archive was closed, before the run was finished. Everything such a run stored is kept.

**`backup_run_folders`**: one row per folder scanned in a run. This is the per-run coverage record.

| Column | Meaning |
|---|---|
| `captured_epoch` | The server's UIDVALIDITY for the folder when the scan began. |
| `uid_count`, `lowest_uid`, `highest_uid` | How many UIDs the server listed, and the smallest and largest. Set only by a completed scan. |
| `status` | `scanning`, `completed`, `failed` or `interrupted`. |
| `messages_stored`, `bytes_stored` | Occurrences of this folder first stored by this run, and their total size. Derived by counting `messages` rows whose `stored_by_run` is this run. Filled in when the scan or the run ends. |
| `messages_present`, `messages_absent` | For a completed scan: how many occurrences of the folder were present and absent afterwards. |
| `messages_failed` | Messages the server listed that could not be fetched or stored. |
| `error` | The error text of a failed scan. |

### Presence

`source_presence` says whether a message was still on the mail server at the last **completed** scan of its folder.

- Only a scan that read the folder's complete list of UIDs changes presence. It marks every occurrence the server no longer lists as `absent`, and every listed one as `present` with `last_seen_at` set to the scan's end time.
- A scan that failed or was interrupted changes no message at all.
- `absent` never removes anything. The message's bytes and its row stay in the archive.

An archive is therefore not a snapshot of one moment: it is everything that was ever backed up, with a note of what was still on the server last time anyone could tell.

### Epoch changes

When a server changes a folder's UIDVALIDITY, all its earlier UIDs are void and every message is offered again under new UIDs. Storing them again would duplicate the folder. Instead, a message whose bytes equal an occurrence stored under an earlier epoch is **re-bound**: the existing row keeps its `local_uid` and `first_seen_at`, its `source_epoch` and `source_uid` are updated, and a second row is added to `source_observations`. Each existing occurrence is re-bound at most once per epoch, so two identical copies on the server remain two occurrences. When several occurrences qualify, one with the same `internal_date` is preferred, then the lowest `local_uid`.

After the scan of the new epoch completes, occurrences that were not re-bound are marked `absent`.

## 6. Reading an archive by hand

Open the index read-only so that nothing is changed:

```bash
sqlite3 -readonly Family.mailarc/index.sqlite
```

List the accounts and folders with their message counts:

```sql
SELECT a.label, f.id AS folder_id, f.display_name, hex(f.wire_name) AS wire_name_hex, count(m.id) AS messages
FROM folders f
JOIN archived_accounts a ON a.id = f.account_id
LEFT JOIN messages m ON m.folder_id = f.id
GROUP BY f.id
ORDER BY a.label, f.id;
```

List the messages of folder 1 with the path of each message file:

```sql
SELECT m.local_uid,
       m.internal_date,
       m.flags,
       m.source_presence,
       'objects/' || substr(m.object_hash, 1, 2) || '/' || m.object_hash || '.eml' AS file
FROM messages m
WHERE m.folder_id = 1
ORDER BY m.local_uid;
```

Each `file` is a standard `.eml` message that any mail program can open. To copy all messages of a folder out under readable names (run from inside the archive directory, on Linux or macOS):

```bash
mkdir -p ../export
sqlite3 -readonly -separator ' ' index.sqlite \
  "SELECT local_uid, 'objects/' || substr(object_hash, 1, 2) || '/' || object_hash || '.eml' FROM messages WHERE folder_id = 1" |
while read -r uid file; do
  [ -e "../export/message-$uid.eml" ] || cp "$file" "../export/message-$uid.eml"
done
```

See the history of backup runs:

```sql
SELECT sequence, started_at, finished_at, status, inventory_complete, messages_stored, messages_absent, warnings
FROM backup_runs
ORDER BY sequence;
```

Find messages that are no longer on the server:

```sql
SELECT f.display_name, m.local_uid, m.last_seen_at, m.message_id_hint
FROM messages m JOIN folders f ON f.id = m.folder_id
WHERE m.source_presence = 'absent'
ORDER BY f.id, m.local_uid;
```

A folder's `wire_name` is bytes. `hex(wire_name)` shows it as hexadecimal; `494E424F58` is `INBOX`.

## 7. The journal

Every backup run appends to its own file, `journal/<run id>.jsonl`. Each line is one JSON object, UTF-8, terminated by a line feed. Lines are only ever appended. The application does not read journals in normal operation: they exist so that the index can be rebuilt if `index.sqlite` is lost or damaged (section 9), and so that an archive can be understood with a text editor.

Every change to the index is written to the journal as one line, in the same step. The journal of a run is therefore a complete account of what that run changed.

Field values use exactly the spellings of the index. A folder is named by `wire_name_hex`: the lowercase hexadecimal form of its `wire_name` bytes. The account is the one in the file's first line.

### Line types

A complete example run, one line per type (lines are wrapped here for reading; in the file each is a single line):

```json
{"type":"run_begin","journal_version":1,"run_id":"b091aee9-d215-4479-8df4-aaf6819f1f45","sequence":1,
 "archive_id":"2e5d339f-48f9-4c09-aeb0-fd67210b034e","started_at":"2026-12-18T16:00:01Z",
 "account":{"id":"3f0c9a52-6d1e-4b7a-9c35-0a1b2c3d4e5f","label":"Anna","host":"mail.example.com","port":993,"username":"anna"},
 "scope":"all_selectable","security_profile":"strict"}

{"type":"folder","wire_name_hex":"494e424f58","display_name":"INBOX","delimiter":"/",
 "attributes":["\\HasNoChildren"],"special_use":null,"local_uidvalidity":1797609602,"observed_at":"2026-12-18T16:00:02Z"}

{"type":"scan_begin","wire_name_hex":"494e424f58","source_epoch":1700000000,"started_at":"2026-12-18T16:00:03Z"}

{"type":"message","wire_name_hex":"494e424f58","local_uid":1,
 "object_hash":"84dc8a6e08a677a96ab4a285271ffdafae810aebca772f8b60d2450571c18a69","byte_length":47,
 "internal_date":"2020-09-13T12:26:57Z","internal_date_origin":"server","flags":["\\Seen"],
 "message_id_hint":"<17@example.com>","source_epoch":1700000000,"source_uid":17,
 "first_seen_at":"2026-12-18T16:00:04Z","observed_at":"2026-12-18T16:00:04Z","outcome":"stored"}

{"type":"flags","wire_name_hex":"494e424f58","local_uid":1,"flags":["\\Flagged","\\Seen"],"observed_at":"2026-12-18T16:00:06Z"}

{"type":"scan_end","wire_name_hex":"494e424f58","status":"completed","uid_count":1,"lowest_uid":17,"highest_uid":17,
 "absent_local_uids":"2","messages_failed":0,"error":null,"finished_at":"2026-12-18T16:00:07Z"}

{"type":"run_end","status":"completed","inventory_complete":true,"warnings":[],"finished_at":"2026-12-18T16:00:08Z"}
```

| `type` | Written when | Effect on the index |
|---|---|---|
| `run_begin` | A run starts. Always the first line of the file. | Inserts or refreshes the `archived_accounts` row. Inserts the `backup_runs` row with status `running`. |
| `folder` | A folder is first stored, or its observed metadata changed. | Inserts the `folders` row with `next_local_uid` 1, or updates `display_name`, `delimiter`, `attributes` and `special_use`. `local_uidvalidity` is only used on insert. |
| `scan_begin` | The scan of one folder starts. | Inserts the `backup_run_folders` row with status `scanning`. |
| `message` | An occurrence is stored (`outcome` is `stored`) or re-bound after an epoch change (`outcome` is `rebound`). | Inserts the `objects` row if new. Inserts the `messages` row, or replaces every column of the row with the same folder and `local_uid`. Sets `source_presence` to `present` and `last_seen_at` to `observed_at`. Adds the `source_observations` row. Raises the folder's `next_local_uid` to at least `local_uid` + 1. For `stored`, sets `stored_by_run` to this run. |
| `flags` | The flags of a known occurrence changed. | Updates `messages.flags`. |
| `scan_end` | The scan of one folder ends. | See below. |
| `run_end` | The run ends. | Marks scans still `scanning` as `interrupted`, totals the run's counts, sets `status`, `inventory_complete`, `warnings` and `finished_at`. |

Fields of `run_begin`:

| Field | Meaning |
|---|---|
| `journal_version` | 1. |
| `run_id` | The run's UUID. Must equal the file name without `.jsonl`. |
| `sequence` | The run's position in the archive's history. Journals are replayed in this order. |
| `archive_id` | Must equal the manifest's. A journal from another archive is not replayed. |
| `account` | The account backed up: `id`, `label`, `host`, `port`, `username`. No secrets. |
| `scope`, `security_profile`, `started_at` | As the columns of `backup_runs`. |

Fields of `scan_end`:

| Field | Meaning |
|---|---|
| `status` | `completed` or `failed`. |
| `uid_count`, `lowest_uid`, `highest_uid` | The UIDs the server listed. Zero and null for a failed scan. |
| `absent_local_uids` | For a completed scan: **every** local UID of the folder that is absent from the server after this scan, as a set in IMAP style: ascending, comma-separated, with `a:b` for a run of consecutive numbers, for example `3,7:9,15`. Every other occurrence of the folder is present, and gets `finished_at` as its `last_seen_at`. Empty for a failed scan. |
| `messages_failed` | Messages listed by the server that could not be fetched or stored. |
| `error` | The error text of a failed scan, otherwise null. |

A `scan_end` with status `failed` changes only the `backup_run_folders` row. It never changes a message.

A run whose journal has no `run_end` line never ended. When the journals are replayed, such a run gets status `interrupted`, `inventory_complete` 0 and no `finished_at`, and its scans without a `scan_end` get status `interrupted`.

### Void lines

A line is written and synced to the journal **before** the index transaction it belongs to is committed. If the process dies between those two steps, the journal has a line for a change the index never made. Such a line is called void.

A void `message` line always describes a real message whose bytes are safely in `objects/`. When the interrupted write is retried:

- if nothing else was stored in that folder in between, the retry gets the same `local_uid` and its line simply repeats the void one;
- if another message was stored first, it gets that `local_uid`, and its `message` line supersedes the void one.

This is why the rule for replay is: **the last `message` line for a folder and `local_uid` wins.** If it names a different `object_hash` than the row already there, the row is replaced and the `source_observations` rows of the replaced row are removed.

Counts of stored messages are derived by counting rows, not lines, so a repeated or superseded line is not counted twice.

If the interrupted write is never retried (the message was deleted on the server before the next backup), the index has no row for it but a rebuild will produce one. The rebuilt index can then contain one message more than the lost one did. This direction is deliberate: a rebuild errs on the side of keeping mail.

The last line of a journal may be incomplete if the process died while writing it. A reader skips any line that is not valid JSON, wherever it is, and carries on.

## 8. Verifying an archive by hand

The name of every object file is the SHA-256 of its content. To check the whole archive on Linux, from inside the archive directory:

```bash
find objects -type f -name '*.eml' | while read -r f; do
  expected=$(basename "$f" .eml)
  actual=$(sha256sum "$f" | cut -d ' ' -f 1)
  [ "$expected" = "$actual" ] || echo "CORRUPT: $f"
done
```

On macOS use `shasum -a 256` in place of `sha256sum`. On Windows, in PowerShell:

```powershell
Get-ChildItem objects -Recurse -Filter *.eml | ForEach-Object {
  $actual = (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower()
  if ($actual -ne $_.BaseName) { "CORRUPT: $($_.FullName)" }
}
```

To check a single file: `sha256sum objects/84/84dc8a6e…8a69.eml` must print the same 64 digits as the file's name.

That proves each file present is intact. To find files the index expects but that are **missing**, list what the index refers to and test each path:

```bash
sqlite3 -readonly index.sqlite \
  "SELECT 'objects/' || substr(hash, 1, 2) || '/' || hash || '.eml' FROM objects" |
while read -r f; do [ -f "$f" ] || echo "MISSING: $f"; done
```

To find **orphans** (complete files the index does not refer to), compare the other way:

```bash
find objects -type f -name '*.eml' | while read -r f; do
  hash=$(basename "$f" .eml)
  [ -n "$(sqlite3 -readonly index.sqlite "SELECT 1 FROM objects WHERE hash = '$hash'")" ] || echo "ORPHAN: $f"
done
```

The three findings mean different things:

| Finding | Meaning | What to do |
|---|---|---|
| Corrupt | The file's bytes changed after it was written (disk fault, accidental edit). | Restore that one file from another copy of the archive, or back the mailbox up again into a new archive. The application reports it and never overwrites it by itself. |
| Missing | The index refers to a file that is gone. | As for corrupt. |
| Orphan | A complete message file with no index row, left by an interrupted write. | Nothing. It is harmless and will be adopted if the same message is backed up again. |

The index itself can be checked with SQLite:

```sql
PRAGMA integrity_check;
PRAGMA foreign_key_check;
```

The first must answer `ok` and the second must return no rows.

A hash proves that the stored bytes are unchanged. It does not prove who wrote them or that a message is safe to open.

## 9. Rebuilding the index

If `index.sqlite` is lost or damaged, it can be rebuilt from the journals (`verify --rebuild-index` in the command line tool). The rebuild:

1. takes the writer lock;
2. reads the first line of every `journal/<uuid>.jsonl`, keeps the files whose `run_id` matches their name and whose `archive_id` matches the manifest, and orders them by `sequence`;
3. creates a new index in `.tmp/` and applies every line of every journal in order, exactly as section 7 describes;
4. marks runs without a `run_end` as `interrupted`;
5. renames the old `index.sqlite` (and any `-wal`, `-shm` or `-journal` file beside it) to `index.sqlite.replaced-<time>` and moves the new index into place.

Nothing is deleted. A line that is damaged, longer than 16 MiB or inconsistent with the lines before it is skipped and reported, and the rest is recovered. The message files are not read; run a verification afterwards to learn whether any file a journal mentions is missing.

The rebuilt index has the same rows as the original, including row numbers, with the single exception described under "Void lines".

`manifest.json` is required for a rebuild. It is six lines of text and can be written again by hand from section 3 if it is lost: the `archive_id` is in the first line of every journal.

## 10. Versions and compatibility

There are two version numbers.

| Number | Where | Changes when |
|---|---|---|
| `format_version` | `manifest.json` | Something changes that an older reader would misunderstand: the layout, the hash, the meaning of an existing column or journal field. |
| Schema version | `PRAGMA user_version` of `index.sqlite` | A table, index or column is added. |

Rules:

- Within `format_version` 1, every schema change is **additive**: new tables, new indexes, and new columns that are nullable or have a default. An older version of the application can therefore keep reading and writing an index that a newer version has upgraded. It leaves the higher schema version in place.
- New journal line types and new fields may be added. A reader ignores fields it does not know, and skips lines whose `type` it does not know.
- An archive whose `format_version` is higher than the application supports is never written. It may be opened read-only, with a notice that the application should be updated, if its index is still readable.
- A reader never creates an empty index in place of a missing one.

## 11. Copying, moving and backing up an archive

An archive is plain files. Copy the whole directory with any tool.

**Copy only a closed archive.** Close it in the application first. A closed archive contains no `index.sqlite-wal` and no `index.sqlite-shm`. If either file is present, the archive is open or the application did not exit cleanly: open and close it once with the application before copying.

On Windows, `writer.lock` is locked while the archive is open, so a copy made at that moment is expected to report that file as in use. That is the same warning in another form.

After copying, verify the copy (section 8).

It is safe to copy `writer.lock`, `.tmp/` and empty directories, and safe to leave them out: a writer recreates them.

Not tested, and therefore not recommended for an archive that is being written to:

- network shares (SMB, NFS): file locking and SQLite's write-ahead log are not reliable on all of them;
- folders managed by a cloud-sync client (OneDrive, Dropbox, iCloud Drive, Google Drive): the client may upload `index.sqlite` while it is changing, or replace files with placeholders.

Keeping a **copy** of a closed archive in such places is fine.

## 12. Limits

A value over its limit is refused with an error. It is never shortened.

| Item | Limit |
|---|---|
| `manifest.json` | 65,536 bytes |
| Folder wire name, folder display name | 4,096 bytes each |
| One flag, keyword or folder attribute | 255 bytes, no spaces or control characters |
| Flags on one message, attributes on one folder | 256 |
| Message-ID hint | 1,024 bytes |
| Account label, host, user name | 1,024 bytes each, no control characters |
| One warning or error text | 2,000 bytes |
| Warnings on one run | 1,000 |
| One journal line | 16 MiB |
| Any single text or blob value in the index | 16 MiB |
| Local UIDs per folder | 4,294,967,295. When they are used up the folder accepts no more messages. UIDs never wrap around. |
| Message size | Not limited by the format. The application applies its own per-message ceiling when fetching and restoring. |

## 13. How the application treats an archive it opens

An archive may come from anywhere, so it is treated as untrusted input:

- `manifest.json`, `index.sqlite`, `writer.lock`, `objects`, `journal`, `.tmp`, every two-character directory under `objects` and every object file must be an ordinary file or directory. A symbolic link or Windows junction in any of those places is refused and not followed.
- No path is built from text found in the manifest, the index or a journal. Hashes and UUIDs are validated before they are used as names.
- Every value read from the index or a journal is validated (form, range, length) before use. A malformed value is reported as a damaged index.
- The index is opened with triggers and views disabled, with SQLite's defensive mode on, and without the ability to load extensions. All statements use bound parameters.
- Missing and corrupt objects are reported. Nothing is repaired, overwritten or deleted automatically.

## 14. What the format does not promise

- **Durability depends on the operating system and the disk.** Files and directories are synced at each step on Linux and macOS. On macOS, a directory sync does not force the drive's own write cache. On Windows, directory entries cannot be synced explicitly; NTFS journals them itself. A drive that lies about having written data can lose the most recent messages of an interrupted backup. Already stored messages are not at risk from this, because their files are never rewritten.
- **File systems without hard links** (FAT32, exFAT, some network shares): an object receives its final name by "check that it is absent, then rename" instead of by one indivisible step. With the single-writer lock this is safe, but it is a weaker guarantee.
- **The single-writer lock is advisory on Linux and macOS.** It stops a second copy of the application. It does not stop another program from modifying files.
- **Only symbolic links and junctions are detected.** Other kinds of Windows reparse point, such as cloud-sync placeholders, are not.
- **An archive is not tamper-evident.** Someone who can write to the directory can replace a message file and its index row consistently. Hashes detect accidents, not adversaries.
- **Internal dates lose their original time zone offset.** They are stored as UTC instants.
