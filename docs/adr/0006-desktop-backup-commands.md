# ADR 0006: How the desktop runs a backup

- **Status:** Accepted
- **Date:** 20 December 2026
- **Milestone:** M2 (backup), desktop half
- **Code:** `src-tauri/src/backup.rs`, `src-tauri/src/runner.rs`, `src-tauri/src/engine.rs`, `BackupService::backup_planned` in `crates/mailsave-core/src/backup/service.rs`

## Context

The command line plans and runs a backup in one call, seconds apart. The desktop shows the plan first and starts it when the person says so, which may be minutes later. Three questions follow:

1. Which plan runs: the one the person read, or a new one made at "Start"?
2. A backup lasts minutes or hours, and the engine's futures are not `Send` (ADR 0005). How does a command start one and return?
3. The person chooses an archive folder and a file for the report. Section 12 allows "the native file picker". How much of it does the window get?

## Decision

### 1. The plan the person read is the plan that runs, and it never leaves Rust

`plan_backup` keeps the engine's plan in memory (`runner::Runner`) under its plan ID and sends the window a summary (`PlanSummary`). `start_backup` takes only that ID. The engine gained `BackupService::backup_planned`, which creates the job from a given plan instead of planning again; `backup` now shares its second half.

- The window cannot hand in a plan of its own: there is nothing to validate but an ID.
- What runs is the captured inventory the person saw (RR-1). Mail that arrived since belongs to the next run, as section 4.2 says, and is counted as such.
- A plan is used once and refused after 30 minutes. The engine still checks the account and its own 24-hour limit when the run starts (PL-4).
- Plans are lost when MailSave closes. That is the right thing to lose: the person reviews a fresh one.

Replanning at "Start" was rejected: the numbers the person agreed to could silently differ from what runs.

### 2. A thread per job, detached; events out, snapshots on demand

`Engine::detach` starts the job on its own OS thread with its own database handle and a current-thread runtime, as every M1 command does, but does not wait for it. The command waits only until the job record exists (the first state event) and returns its summary. The job's state changes, "waiting" and progress go to the window as `job_state_changed`, `job_progress` and `job_finished`; `list_jobs`, `get_job` and `get_report` are the truth when an event was missed.

The runner remembers each job this window runs with its `StopSignal`. Pause and cancel go through `BackupService::request_stop`, exactly like `mailsave jobs pause`, so the same state rules apply to jobs of either program; for a job this window runs the signal is raised too, so it is seen without waiting for the database to be read. "Stop now" exists only for those jobs. The runner is also what the updater asks before installing (`work::Work`), replacing the `NoJobsYet` stand-in.

One job at a time is the engine's application lock, not anything in the shell: a second job started from the window waits and says so.

### 3. Dialogs from Rust, paths checked again

`tauri-plugin-dialog` 2 (MIT or Apache-2.0; it brings `rfd` and `tauri-plugin-fs`) is used from Rust only. The window's capability grants no dialog permission. `choose_folder` opens the folder picker and returns the path; `export_report` opens the save dialog and writes there itself, refusing a file that exists. Every path the window sends back (a typed one too, which the form allows for people and machines without a working picker) is checked in Rust before use.

## Consequences

- The window cannot write a file anywhere, and cannot start a backup of anything but a plan the engine made.
- A plan older than 30 minutes, or one from before a restart, needs a new review. The window says so and keeps the person's choices.
- Closing the window ends the process and with it the job threads. The job is then interrupted and resumable, and the archive consistent (ADR 0005). Asking first on close (J-3) is not built yet.
- Three more crates in the desktop app's licence list.
