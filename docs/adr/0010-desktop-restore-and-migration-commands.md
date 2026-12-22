# ADR 0010: How the desktop runs a restore and a migration

- **Status:** Accepted
- **Date:** 21 December 2026
- **Milestone:** M5 (full UI), restore and migration screens
- **Code:** `src-tauri/src/transfer.rs`, `src-tauri/src/runner.rs`, `src-tauri/src/backup.rs` (`WindowEvents`), `ui/src/screens/transfer/`

## Context

The engine can restore an archive, migrate through an archive and migrate directly (ADR 0007, 0008, 0009). The command line drives all three. The desktop had commands for backups only (ADR 0006). Four questions came with the new screens:

1. A migration is several jobs: a backup and a restore, or in direct mode a pair per round. Is it a job of its own in the window?
2. Which plan runs when the person presses Start?
3. What happens when two archived folders would land in one destination folder?
4. Section 12 lists `plan_transfer`, `get_plan` and `start_job`. Are those the commands?

## Decision

```mermaid
sequenceDiagram
    participant W as Window
    participant R as Rust commands
    participant E as Engine thread
    W->>R: plan_restore(form)
    R->>E: read-only plan
    E-->>R: RestorePlan
    R-->>W: plan + its ID (the plan stays in Rust)
    W->>R: start_restore(planId)
    R->>E: restore job from that plan
    R-->>W: JobSummary (the job exists)
    E-->>W: job_state_changed, restore_progress, job_finished (hints)
    W->>R: get_job / get_restore_report (the truth)
```

### 1. A migration is not a job. It is ordinary jobs on one thread

`run_migration` runs the engine's backup job and restore job (or the direct rounds) one after the other on one engine thread and answers when the whole migration has ended, with a `MigrationOutcome`: how it ended, the jobs it ran, and for direct mode the summed totals. While it runs it sends `migration_step` events ("backing up", "delivering round 3"), each with the ID of the job of that step, so the window follows that job with the same progress panel and events every other job has.

- No new job kind, no new table, no new report: the Jobs screen lists the backup and the restore, and each has the report it always had.
- A migration that was stopped is continued the way the command line does it: run it again. Nothing is fetched or added twice (RR-1, RR-2).
- The cost: no single "migration" row in Jobs, and in direct mode two rows per round. STATUS.md lists it as open.

### 2. A restore runs the plan the person read; a migration plans again at Start

`plan_restore` keeps the engine's plan in `runner::Runner` under its ID, next to backup plans, for 30 minutes and one use. `start_restore` takes only the ID, as `start_backup` does (ADR 0006).

`plan_migration` is a preview only. A migration's restore half cannot be planned before its backup half has run, so the preview shows the source side, and the destination side only when the archive already holds mail of that source. `run_migration` takes the form again and the engine plans each half when its turn comes. The person is told on the plan screen that mail the backup adds is restored as well.

### 3. A plan with folder conflicts cannot be started

`start_restore` refuses a plan whose mapping has conflicts, before a job exists, and keeps the plan so that the screen still shows it. The person changes the folder rules and plans again. The window words each kind of conflict itself; the engine's own sentence names command-line options and is only the fallback.

### 4. Named commands instead of `plan_transfer` and `start_job`

`plan_restore`, `start_restore`, `get_restore_report`, `plan_migration` and `run_migration`, with the events `restore_progress` and `migration_step`. This follows `plan_backup` and `start_backup` (ADR 0006): each command has one typed form and one typed answer, and a restore form cannot be sent where a backup form is expected. `resume_job` and `export_report` look up the job's kind and do the right thing for a restore.

## What was not built

- A restore plan is not shown again in the job's detail once the job runs.
- The direct spool size cannot be chosen in the window; it is the engine's default (2 GiB, less when the disk is short).
- Pausing a migration's current job ends the migration; there is no "pause the whole migration" state.

## Consequences

- The window never holds a plan, a password or a transcript: only IDs, counts and the engine's reports. The canary test covers every answer, error and event of the new commands.
- Everything the engine promises about a restore holds in the window unchanged, because the window starts the same job the command line starts.
