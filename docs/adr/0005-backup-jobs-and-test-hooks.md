# ADR 0005: Where a backup's state lives, how sync meets async, and the test-only stopping points

- **Status:** Accepted
- **Date:** 19 December 2026
- **Milestone:** M2 (backup)

## Context

M2 is the first milestone in which MailSave copies real mail. Four design questions had to be settled before the backup engine could be written, and each has a wrong answer that looks reasonable.

1. The specification lists a `job_items` table with per-message state. A backup already records every stored message in the archive. Should the job database record each message too?
2. The archive is synchronous (SQLite and `fsync`). The IMAP side is async. Where do they meet, and what stops a slow disk from filling memory with fetched mail?
3. A plan captures an inventory before a run (RR-1). What exactly is captured, and what does a run do when the mailbox has moved on?
4. Acceptance test A10 asks that the process be killed "after object write, after index commit" and recover. A test cannot kill a real process at such a moment without help from inside it. How is that help kept out of a shipped program?

## Decision

### 1. No per-message rows for backup: the archive is the record

The application database gets `jobs` and `job_folders` (migration 3) and no `job_items`.

For a backup, a message is "done" exactly when its index row and journal line are committed in the archive, and the archive commits them in one transaction after the bytes are durable. A second list of message states in another database would be written at a different moment and could only disagree with the first. DB-3 already says which one wins ("archive transactions are authoritative; job counters are reconciled from them").

So a backup never asks "what did the last run finish?". For every folder it lists the server's UIDs and asks the archive which of them it holds under the folder's current UIDVALIDITY. The difference is what it fetches. A rerun, a resume after a pause and a recovery after a kill are the same code path, and none of them can skip a message because a counter said so (RR-1: a high-water mark is never proof).

What the job database does hold:

| Table | Holds | Written |
|---|---|---|
| `jobs` | Kind, state, account, archive path, the plan as JSON, queue position, a pending pause or cancel request, the archive's run ID, the final report as JSON, an error code and text | At each state change, checked against the state machine in the same transaction |
| `job_folders` | Per folder: state, UIDVALIDITY, counts | When a folder is finished, after the archive committed it |

Failed messages are listed in the job's report, not in a table. They need no row to be retried: the archive does not hold them, so the next run fetches them again.

A job whose program was killed has no report of its own. `mailsave report` then builds one from the archive's record of that run (the run's rows and folder scans), says that it did, and claims nothing it cannot know (no failed-message list, no verification).

`job_items`, `transfer_mappings` and `attempts` arrive with restore and migration. There they are needed: an `APPEND` has an outcome that only the job knows about.

A `job_events` timeline was not added. Nothing in a backup report needs it.

### 2. The archive runs on its own thread, one request at a time

`backup::ArchiveThread` owns the archive writer on a dedicated operating-system thread. The engine sends it one closure at a time through a channel that holds one request, and awaits the answer.

- The async thread never blocks on the disk, so timers and stop requests keep working while a large message is synced.
- There is no queue between the network and the disk. The engine fetches the next message only after the previous one is stored, so at most one message is in flight. A slow disk therefore slows the fetching down (RL-2) and the payload budget of RL-4 is simply "one message, counted twice while the IMAP library receives it".
- Every archive call goes through one thread, in the order the engine made them.

A worker pool or a pipeline with stages was rejected: a backup has one connection and one writer, and the durable write (two `fsync`s and a commit per message) is the slow part, not the hand-over.

The engine's future is not `Send`, because the account service that supplies the password is tied to one thread. A front end drives a backup on one thread with a current-thread runtime, as the connection use cases already require.

### 3. A plan captures UID sets; a run fetches only what is in them

A plan stores, per folder, the UIDVALIDITY and the set of UIDs as IMAP-style ranges (`1:5000,5002`), plus the count and announced bytes of the messages the archive does not hold yet. Sizes per message are not stored: they are only summed.

A run then:

- refuses to start if the saved account no longer matches the plan's snapshot, or the plan is older than 24 hours;
- skips a folder whose UIDVALIDITY is no longer the planned one, and says to run the backup again;
- fetches a new message only if its UID is in the captured set. A message that arrived after the plan is counted as "left for the next run", as section 4.2 says. This is not a warning;
- reports a planned message that is gone as vanished (`source_vanished`), which makes the job "completed with warnings" (JB-3);
- compares the server's capabilities with the plan's and reports a difference, but carries on: a backup uses nothing beyond the base protocol.

`mailsave backup` plans and runs in one go, so the window in which the mailbox can move on is seconds.

### 4. Test-only stopping points behind a feature that cannot ship

The engine calls `backup::hooks::reach(point)` at three places: after a message's bytes are durable, after its index commit, and after each message of a folder. In a normal build the function is empty.

With the cargo feature `test-hooks`, and only then, it reads two environment variables (which point, and a file to create), creates the file when the point is reached, and waits. The test (`crates/mailsave-cli/tests/cli_backup_crash.rs`) sees the file and sends the process a real `SIGKILL`. The kill is real; only the timing is arranged.

Three things keep this out of a shipped program, each checked by `crates/mailsave-core/tests/release_safety.rs`:

1. No default feature set includes `test-hooks`.
2. Nothing that builds or ships a release names it: not `scripts/build-installer.sh`, not `release.yml` or `rollback.yml`, not the desktop app's manifest.
3. `hooks.rs` has a `compile_error!` for the combination "feature on, debug assertions off". Every release profile has debug assertions off, so a release build that asked for the feature by mistake fails to compile.

`crates/mailsave-cli/tests/cli_backup.rs` also runs a normal build with the two variables set and checks that the backup simply completes.

A file system trait with injectable failures was considered and rejected for the reason `archive/fault.rs` already gives for the archive's own crash tests: the interesting boundaries are between steps, and a trait around every file call is an abstraction the product never needs. An environment variable honoured by every build was rejected outright: a variable must never be able to stop a real backup.

## Consequences

- A backup's correctness after any interruption rests on two things only: the archive's own transactions, and "list, then ask the archive". Both are exercised by killing the real program.
- The job list can be wrong about nothing that matters. At worst a job says `running` when its program is dead; the next program to take the application lock marks it `interrupted`.
- Throughput is bounded by one message at a time and three durable writes per message. On the test machine that was about 330 messages per second for small messages with a debug build (100,000 messages in 301 seconds). Batching several messages into one index transaction would be faster and is a later optimisation with its own crash analysis.
- A damaged or missing object in an archive is not healed by a later backup: the index says the message is archived, so it is not fetched again. `mailsave verify` says so. A repair command is future work.
- The crash tests need `--features test-hooks` and are unix only (`SIGKILL`).
