# ADR 0008: Settling a lost answer, continuing a restore, and the one thing a rerun may change

- **Status:** Accepted
- **Date:** 21 December 2026
- **Milestone:** M4 (resilience and reruns)
- **Builds on:** [ADR 0007](0007-restore-and-safe-append.md), which it changes in two places (noted below)

## Context

After M3 a restore was safe and blunt. When the answer to an `APPEND` was lost, the run stopped and a person had to start a new one. A stopped restore could not be continued. And a migration that was run again during a cut-over copied new mail but left read and flagged state as it was on the first day.

M4 asks for all three (specification 9.5 step 5, 9.6, journey 4.4 step 9). Each one pulls against a promise in `AGENTS.md`:

1. Settling an unknown `APPEND` inside the run means sending a message a second time in some cases. *Never retry blind.*
2. Continuing a job means trusting what a dead process wrote down. *Never report a verification level that was not reached; never hide a failure.*
3. Flag sync means sending `STORE` to a destination, which ADR 0007 made impossible on purpose. *Never change a message the app did not create.*

## Decision

### 1. A lost answer is settled by looking, in the same run, and a message is sent at most twice

```mermaid
stateDiagram-v2
    [*] --> append_intent: intent and boundary UID on disk
    append_intent --> acknowledged: OK
    append_intent --> needs_reconciliation: the answer never arrived
    needs_reconciliation --> adopted: wait, reconnect, look above the boundary - found once
    needs_reconciliation --> append_intent: looked - not there, and this was the first send
    needs_reconciliation --> stays: not there after the second send, several look-alikes, or the server cannot be reached
    adopted --> [*]
    stays --> [*]: the job needs a person, or is continued later
```

- The item is marked `needs_reconciliation` **before** anything else happens, so a crash during the looking leaves the truth on disk.
- The link then waits as long as it would before a first retry (`Link::settle`). A server that received the whole message may still be storing it; looking at once would miss it and cause the duplicate this is all about.
- It looks only above the boundary recorded with the intent (the folder's `UIDNEXT` before the send), and compares by content, exactly as M3 did for servers without `UIDPLUS`.
- **Found once:** the message is adopted. It is not sent again.
- **Not found:** it is sent once more. This is not a blind retry: MailSave has looked. `MAX_SENDS` is 2. If the second answer is lost as well and the message is still not there, the run ends as `append_outcome_unknown`; a connection that eats every `APPEND` is not something to push against.
- **Several matches, or more arrivals than can be compared:** the message stays unresolved and the run goes on with the next one. At the end the job is `needs_attention` with `unresolved_messages` (JB-3: an uncertain message never ends as "completed").
- **The destination cannot be reached to look:** the run ends as `append_outcome_unknown`, the item stays `needs_reconciliation`, and whoever continues looks first.

This replaces ADR 0007's "running the restore again is the reconciliation" for the common case. That path still exists and is still safe.

**An adopted message is recorded as "matched", not "created".** MailSave never heard the server say it stored that message. If another program delivered an identical message in the same second, the one MailSave found could be that one. Adoption cannot tell, so it takes the cautious reading: the message is treated like mail that was already there. It is counted apart (`adopted`), the report says why, the run ends "with warnings", and flag sync (below) never touches it.

### 2. A restore job can be continued, and its report covers the whole job

`RestoreService::resume` runs the job's stored plan again under the same job ID. There is no checkpoint to load. The engine asks the same question for every message of the plan that it asks on any rerun: is it recorded as placed, and is it still there?

- Recorded by **this job** and still there: counted as what it was (added, with its level), not sent. The report gets a line saying the job was continued and the counts cover all of it.
- Recorded as acknowledged but never fetched back (a stop cut the check short): fetched back now, and the level is raised (`verified_later`).
- Announced, outcome never recorded: an intent left by a killed process is turned into `needs_reconciliation` when the next program takes the application lock (this was already so in M3), and the continued run finds the message by content or sends it.

"Stop now" never cuts an `APPEND` in half (`Link::once` is not cancellable): a half-sent message would be an unknown outcome for no reason. It does skip the read-back, which is why `verified_later` exists.

Two test-only stopping points were added for the kill tests (`restore_before_append`, `restore_after_append`), under the same `test-hooks` feature and the same release guards as ADR 0005.

### 3. Flag sync: two more commands at a destination, fenced three ways

Flag sync needs `SELECT` (a folder must be open for writing) and `UID STORE`. ADR 0007 forbade both at a destination. They are now possible, and only in this shape:

| Fence | Where | What it stops |
|---|---|---|
| The driver | `store_is_forbidden`, on every session | Any `STORE` without `UID`, any that replaces the whole flag list, any that names `\Deleted`. A source session still refuses every `STORE` |
| The audit | `destination_violations` stays strict | A restore that was **not** asked to sync flags and sent `SELECT` or `STORE` anyway ends as `destination_rule_broken`. Only a run whose plan has `sync_flags` takes those two verbs out of its violations |
| The engine | `seen_before` and `sync_flags` | Only mappings with origin `created` are ever put on the list (FS-3). Matched and adopted messages are not |

Before changing a message, the engine reads its flags and compares them with the flags it **last saw there** (`flags_seen`, new in application database version 5; `flags_set` is what was asked for). If they differ, somebody else changed them, and the message is skipped and counted (FS-2). Keeping "seen" apart from "set" matters on a server that cannot store keywords: what MailSave set and what the server kept differ from the first day, and without the second column every such message would look "changed by somebody" for ever.

Changes are sent as `+FLAGS.SILENT` and `-FLAGS.SILENT` with exactly the flags that differ, never as a replacement list, so a flag that appears between the read and the write is not wiped. `\Deleted` and `\Recent` are never in either list. A message marked `\Deleted` at the source is not followed: the destination copy keeps its flags and stays.

A refused flag change ends that folder's flag sync, not the restore: the mail is where it should be. It is reported and the run ends "with warnings".

**Defaults.** On for `migrate`, off for `restore`; `--no-flag-sync` and `--sync-flags` override (FS-1: "on by default for migration reruns, switchable in the plan"). The plan counts how many messages would be updated.

### 4. The plan knows about re-copies and the inventory it captured

The planner now checks which earlier mappings are still at the destination (one `EXAMINE` and one UID list per folder that has mappings) and reports `to_copy_again` (MT-7). A run handles the archive's messages up to the highest one the plan saw; mail a backup adds to the archive after the plan was made belongs to the next restore (A21, JB-5).

## Consequences

- A dropped connection in the middle of an upload no longer needs a person in the common cases. It costs one reconnect, one short wait and a comparison.
- The promise "at the destination MailSave only reads, creates folders and adds messages" is now "…and, when asked to sync flags, changes flags of messages it added". Every report says which of the two the run was, from the commands actually sent.
- A message can be sent twice. Only after MailSave looked and did not find it; never a third time.
- Adoption is conservative: an adopted message will not get flag updates later. That is a small, reported loss chosen over changing a message that might be somebody else's.
- Application database version 5 adds one nullable column. Older data opens unchanged; messages restored before M4 have no "seen" flags and fall back to the flags that were set.
- Not decided here: reordering the queue, `jobs retry` for single failed messages, and what the desktop shows for any of this (M5).
