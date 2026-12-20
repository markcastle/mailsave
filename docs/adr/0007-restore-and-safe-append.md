# ADR 0007: How a restore writes to a mailbox without ever guessing

- **Status:** Accepted
- **Date:** 20 December 2026
- **Milestone:** M3 (restore and migration via archive)

## Context

M3 is the first milestone in which MailSave writes to a mail server. A backup can be wrong and be run again; a restore that is wrong leaves duplicates, or worse, in somebody's mailbox. Five questions had to be settled, and each has a tempting answer that breaks a promise in `AGENTS.md`.

1. The adapter has one session type that refuses every writing command. How does a restore get to write without the backup side gaining the ability?
2. `APPEND` is not idempotent, and its answer can be lost. What is recorded, when, and what happens when the outcome is not known?
3. How does MailSave decide that a message "is already there", when UIDs mean nothing across servers and a Message-ID is only a hint?
4. What may be called "verified" when a server changes the bytes it is given?
5. A migration is a backup and a restore. Is it one job or two?

## Decision

### 1. A second session type with its own allow-list

`DestinationSession` wraps the same driver with a different rule: reading commands, `CREATE` and `APPEND`. The rule is enforced in the driver (`Role::Destination`), so a `STORE`, `EXPUNGE`, `DELETE`, `RENAME`, `COPY`, `MOVE` or `SELECT` cannot leave the program from either session type; the attempt is an error (`ForbiddenOnDestination`) and nothing is sent. A fetch that would mark a message as read is refused the same way. A destination folder is opened with `EXAMINE`, never `SELECT`: `APPEND` does not need a selected folder, and a read-only folder cannot have its `\Recent` or `\Seen` state disturbed by the looking.

The writing side is its own trait, `MailboxWriter` (`create_folder`, `append`), implemented only by `DestinationSession`. A `ReadOnlySession` has no such methods, so the backup engine cannot be handed something that writes. Each restore report carries the commands that were sent and whether they stayed within the rule; the tests also read the server's own session logs.

### 2. Intent first, one send, and "unknown" is a state

```mermaid
stateDiagram-v2
    [*] --> pending
    pending --> matched_existing: found at the destination by content
    pending --> append_intent: intent written and committed
    append_intent --> acknowledged: server said OK (V1), mapping recorded
    append_intent --> failed: server said NO, or nothing was sent
    append_intent --> needs_reconciliation: the answer never arrived
    acknowledged --> done: fetched back, level recorded (V2 to V4)
    needs_reconciliation --> [*]: the run stops and says so
    done --> [*]
    matched_existing --> [*]
    failed --> [*]
```

- The per-message record (`job_items`, application database version 4) is committed as `append_intent`, with the folder's `UIDNEXT` at that moment, **before** the `APPEND` leaves.
- The command is sent exactly once (`Link::once`). The session is made ready first, with the usual retries, because nothing has been sent yet. After the hand-over to the socket there is no retry of any kind.
- A `NO` is a definite answer: the item fails with its reason. Over quota ends the run (every further message would fail the same way); no permission or a missing folder fails the folder; too large or "cannot take a NUL byte" fails the one message.
- Any failure after the hand-over that is not a definite answer makes the item `needs_reconciliation`, and the run ends as "needs attention" (`append_outcome_unknown`). It is not retried, in that run or by a timer. A program that dies with an item in `append_intent` gets the same treatment at the next start.
- **Running the restore again is the reconciliation.** The next run looks at the destination first (point 3), finds the message if it arrived and adopts it, and appends it if it did not. Reconciling inside the same run, and continuing a stopped job in place, are M4.

When the server has no `UIDPLUS`, the answer to `APPEND` does not say where the message went. MailSave then opens the folder again and compares the messages between the recorded `UIDNEXT` and the new one by content. Exactly one match is adopted. None, several, or more than 64 new arrivals: the item is reported as unresolved and left for a person. It is never guessed.

### 3. "Already there" is decided by content, and each destination message is used once

Before a folder gets anything, MailSave takes its inventory (UID, size, internal date). For an archived message, candidates are the destination messages nobody has claimed yet that have the same size, or the same internal date, or no hints at all; they are ranked, fetched, and compared by SHA-256 and then by equivalence signature. Only a confirmed candidate is a match. A match is recorded in `transfer_mappings` and **removed from the pool**, so three identical messages at the source need three at the destination (MT-3): one existing copy satisfies one of them and two are appended.

Mappings are keyed by the destination folder's epoch (UIDVALIDITY), so a folder that was recreated is not trusted (MT-6), and a mapped message that is no longer there is copied again (MT-7).

A matched message is left exactly as it is. If its flags or date differ from the archive's, that is counted and reported (`matchedWithDifferentMetadata`), not repaired.

The Message-ID header is not used to find candidates in M3. It would only narrow the search, and it is the hint most often wrong (missing, repeated, rewritten). Size and date are free with the inventory.

### 4. Verification levels are per message, and "equivalent" has a version

Every appended message is fetched back with `BODY.PEEK[]`:

| What comes back | Level recorded |
|---|---|
| The same bytes (SHA-256) | V4 exact |
| Other bytes, same equivalence signature | V3 equivalent (signature v1) |
| Neither, or it cannot be fetched, but it is there with the expected date and flags | V2 metadata |
| Only the server's `OK` | V1 acknowledged |

Signature v1 is the definition proposed in VF-3: `Message-ID`, `Date`, `From`, `To`, `Cc` and `Subject` (unfolded, whitespace normalised), plus the number of attachment parts and the SHA-256 of each one's decoded content. The body text is deliberately not in it; that is where rewriting servers differ. So "equivalent" is a weaker claim than "exact", the report says which messages got which, and the summary never rounds up: a run is "fully verified" only when every added message reached V3 or V4, none failed, none is unresolved and the flags and dates came back as sent.

This is not hypothetical on Dovecot. It keeps ordinary mail byte for byte, and stores `0x80` where a NUL byte was. Seen in the tests: such a message is sent as it is (as a binary literal, which Dovecot accepts), comes back changed, and is reported as V3 with the server labelled "mostly" byte-preserving.

The signature has not been run against Microsoft 365 (spike 3 is still open), so v1 is the specification's proposal, implemented, and not yet the "final definition" VF-3 asks for.

### 5. A migration is two jobs with a gate between them

`mailsave migrate` runs a backup job and then a restore job of the same archive. Between them, `migration::backup_is_fit_to_restore` refuses to go on unless the backup completed and its verification found nothing damaged. Two jobs means each has its own report, state and exit, the existing backup engine is reused unchanged, and a failed restore leaves a complete, verified backup behind. The source and the destination must be different mailboxes (by ID, and by host and user name).

### New dependencies

| Crate | Why | Licence |
|---|---|---|
| `mail-parser` 0.11 | MIME structure for the signature's attachment hashes. Already named for this in the specification's technology table. 0.11 because 1.x needs a newer Rust than the workspace's 1.97 | MIT OR Apache-2.0 |
| `unicode-normalization` 0.1 | Folder names that differ only in Unicode normalisation or case are a mapping conflict (A24) | MIT OR Apache-2.0 |
| `chrono` 0.4, no default features | The date type `imap-codec` takes for an `APPEND`'s internal date. Used only at that boundary | MIT OR Apache-2.0 |

## Consequences

- A lost answer costs a second run instead of risking a duplicate. That is slower and it is the right way round.
- Matching by content fetches candidates. On a destination with many messages of the same size this costs reads; it never costs correctness.
- A destination that drops keywords or changes dates still gets its mail; the report says the metadata was not preserved, and the run is not "fully verified".
- `job_items` holds one row per restored message per job. For a very large restore that is a large table; it is what makes "what did this job do to that message" answerable after a crash.
- The desktop app has no restore screens yet (M5). A restore job started from the command line shows up in the desktop's Jobs list; its report is read with `mailsave report`.
