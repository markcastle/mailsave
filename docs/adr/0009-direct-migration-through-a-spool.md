# ADR 0009: Direct migration is the same two jobs, a spoolful at a time

- **Status:** Accepted
- **Date:** 21 December 2026
- **Milestone:** M5 (direct mode)
- **Builds on:** [ADR 0007](0007-restore-and-safe-append.md) and [ADR 0008](0008-reruns-reconciliation-and-flag-sync.md)

## Context

A migration via archive needs a disk with room for the whole mailbox. Journey 4.4 also offers a *direct* mode: "Messages pass through a bounded local spool and are removed once safely delivered. No archive is kept." Three rules frame it:

- **MG-2:** both modes give the same destination result (acceptance test A31).
- **SP-1:** the spool is a bounded, app-managed directory, and free space is checked before and during the job.
- **SP-2:** a spooled message is removed only after its item reaches a durable final state. Payloads of unresolved items are kept.

The obvious way to build this is a third engine that fetches one message and uploads it straight away. That engine would need its own answers to everything the backup and restore engines already answer and have tests for: a dropped connection in the middle of a message, an `APPEND` whose answer is lost, a kill between two steps, matching what is already at the destination, flag sync on a rerun. Two implementations of those rules would drift apart, and MG-2 would be a hope instead of a property.

## Decision

### 1. A direct migration runs the ordinary backup and the ordinary restore, in rounds

```mermaid
flowchart LR
    S[(Source)] -- "fetch: a backup job<br/>that pauses itself<br/>when the spool is full" --> P[/Spool/]
    P -- "deliver: a restore job" --> D[(Destination)]
    D -. "what is safely there<br/>(transfer records)" .-> R{{Remove delivered<br/>message files}}
    R --> P
    R -- "more to fetch" --> S
```

The spool is a directory in the archive format under MailSave's own data folder (`<data folder>/spool/<source id>-to-<destination id>.mailarc`). Nobody chooses it and nobody is told it is an archive, because it is not kept as one.

One round is: a backup job into the spool, a restore job from the spool, then the removal of every message file that is safely delivered. The spool's **index stays**. That is what makes a rerun cheap and correct: the next fetch asks the source only for what the index does not know, and flag sync still knows which flags were sent.

`restore::direct::migrate_direct` is about two hundred lines that call `BackupService::backup` and `RestoreService::restore`. It adds no IMAP command and no rule about mail. So:

- MG-2 holds by construction, and A31 checks it (in-memory accounts, the tests' own servers through the real program, and Dovecot with the 1,023-message corpus).
- Every promise of the two engines holds unchanged: the source is only read, the destination only gains messages, an intent is on disk before an `APPEND`, an unknown outcome is settled by looking.
- A kill at any moment leaves an interrupted backup or restore job, which is a case both engines already recover from. Running the command again finishes the migration.

### 2. The bound is a byte budget on the backup run

`BackupLimits` has a new optional `run_byte_budget`. At every message boundary the backup engine compares what the run has stored with the budget, and when it is spent it asks *itself* for a pause through its stop signal. The job then pauses in the ordinary way.

The orchestrator has to tell "the spool is full" from "the person pressed Pause". `StopSignal::child()` gives each round a signal that hears everything asked of the person's signal, while a request made of the child stays with the child. A paused fetch with an unraised parent signal is a full spool.

The message that crosses the line is stored whole, so a round can exceed the budget by less than one message. The default budget is 2 GiB (`--spool-size`).

**Free space (SP-1).** Before each round the free space of the spool's disk is read. The round's budget is the smaller of the spool size and what is free beyond a 256 MiB reserve. If that is less than one message of the largest size allowed, the migration ends as "no room" and says how much is needed. Nothing delivered is affected.

### 3. A message file is removed only on positive evidence (SP-2)

After each restore, every message the spool's index knows is looked at, together with the restore's plan and the transfer records:

| The message | Its file |
|---|---|
| Has a place at the destination on record, found there by content (matched or adopted) | May go |
| Has a place on record, added by MailSave, fetched back and checked (V2 or better) | May go |
| Added by MailSave but only acknowledged, the check still owed | **Stays** (the check reads the file) |
| Left out by the person's choices: a folder that is not restored, a message marked deleted | May go |
| Failed, outcome unknown, in a folder that could not be used, or never reached | **Stays** |

A file shared by several messages goes only when every one of them may lose it. The removal takes the archive's writer lock, so it cannot run while a backup is writing into the spool. The function that deletes (`archive::spool::remove_objects`) is private to the crate and is only ever given the spool's path.

What stays is delivered first by the next run, before anything new is fetched, so the spool does not grow by a round on top of it. If the delivering half does not run to its end (a full destination mailbox, a lost connection, a stop), no further round is fetched.

### 4. Each round is a new job, and the summary adds them up

Each fetch is a new backup job with a fresh plan, not a resume of the first one. A plan is valid for 24 hours (PL-4), and a large migration through a slow server can take longer; a fresh plan also picks up mail that arrived meanwhile. The cost is one more listing of the source per round.

`mailsave jobs` therefore shows every fetch and every delivery of a direct migration as its own job with its own report. The command's summary adds them up: what the rounds *did* (added, verified, flags updated) is summed, what they *found* (in scope, left out, failed, unresolved) is taken from the latest round, and "already migrated earlier" from the first.

## Consequences

- **No backup results**, and the program says so before and after.
- **A message deleted at the destination after it was migrated cannot be sent again from the spool**, because its file is gone. A rerun reports it as not migrated and names the way out: `--start-over` deletes the spool, everything is fetched again, what is at the destination is found by content, and only what is missing is added. After starting over, the messages found there count as "already there", so flag sync no longer follows them.
- **Trash, Junk and messages marked deleted are fetched and then dropped** when the person's choices leave them out. The backup half does not know the restore's choices. It costs transfer time, never correctness.
- **A long job list.** A 50 GB mailbox with the default spool is about 25 fetch jobs and 25 delivery jobs.
- **Each round reads the spool's whole index** to decide what may be removed. Not measured on a very large mailbox.
- **"No room" is decided from a measurement**, which another program can change a moment later. A disk that fills during a round fails that backup job with the ordinary storage error; what was fetched before is kept.
- The desktop app can offer direct mode by calling `migrate_direct` with its own events; nothing here is specific to a terminal.

## Alternatives considered

- **A streaming engine, one message from source to destination.** Rejected for the reason in the context: a second implementation of every safety rule. It would also hold two connections' failure modes in one loop.
- **Resuming one backup job for every round.** Fewer rows in the job list, but the stored plan goes stale after 24 hours and does not see new mail.
- **Deleting index entries along with the files.** Then a rerun would fetch the whole mailbox again every time, and flag sync would have nothing to compare with.
- **Pausing from the progress events.** Progress is published about four times a second, so the spool could overshoot by a quarter second of transfer, and tests with a fake clock would never see a pause. The check at the message boundary is exact.
