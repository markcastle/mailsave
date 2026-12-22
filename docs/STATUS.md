# Status

What is really built and tested, as of 21 December 2026. The [specification](SPECIFICATION.md) says what MailSave will do; this page says what it does today. If the two disagree, this page is the honest one.

**In one line:** MailSave can save an account, test its connection and count its folders, and back an account up into an archive, incrementally, from the desktop app and from the command line. All of that only reads from the mail server. From the command line it can also restore an archive into an account and migrate one account into another through an archive; at the destination it only reads, creates folders and adds messages, and on a rerun it can make the flags of messages it added follow the source. A restore survives a lost answer, a stop and a kill without adding a message twice, and can be continued. Restore and migration have no desktop screens yet, and have met one server product (Dovecot), on Linux.

## Milestones

| Milestone | State | Notes |
|---|---|---|
| M0 Foundation and spikes | Mostly done | Open items below |
| M1 Accounts and inventory | Engine, command line and desktop done on Linux | See "M1 in detail" below. The "CLI and UI" gate has evidence on Linux only; Windows and macOS are open |
| M2 Backup | Engine, command line and desktop done on Linux | See "M2 in detail" below. The gate (A02, A07, A23, A30) has evidence on Linux only |
| M3 Restore and migration via archive | Engine and command line done | See "M3 in detail" below. The tests that need no mail server passed in CI on Linux, Windows and macOS; the Dovecot half of the gate (A03, A04, A05) has evidence on Linux only. No desktop screens (they are M5) |
| M4 Resilience and reruns | Engine and command line done on Linux, merged | See "M4 in detail" below. Every test of the gate has evidence on Linux; the ones that need a real server ran against Dovecot only. The tests that need no mail server also passed in CI on Windows and macOS. No desktop screens (they are M5) |
| M5 Direct mode, full UI, OAuth | Direct mode done in the engine and on the command line. Restore and migration screens built and tested below the window, on Linux; not yet run by hand in the real window. OAuth not started | See "M5 in detail" below. A31 passed against in-memory accounts, the tests' own servers and Dovecot. Not built yet: Microsoft 365 sign-in (A04 for Microsoft 365, A18). Not done: a run of the new screens in the real window, the usability walkthrough |
| M6 Release candidate | Not started | |

## What exists

| Part | State | Evidence (Linux x64 only) |
|---|---|---|
| `mailsave-core`: typed IDs, errors, clock, security profiles, account model | Built | Unit tests |
| `mailsave-core::persistence`, `credentials`, `accounts`: application database, credential stores, account service | Built | Unit and integration tests on a real SQLite file. The operating system's credential store ran against a headless GNOME Keyring on Linux only |
| `mailsave-core::tls`: Strict and Pinned on rustls, Legacy TLS on vendored OpenSSL 3.5, required STARTTLS | Built | In-process servers for TLS 1.0 to 1.3, old ciphers and every certificate problem. Linux. The first CI run failed some of these on macOS because of its 825-day rule; the tests and the certificate inspection were changed for it. This page records no macOS result since |
| `mailsave-core::imap`: the IMAP adapter. A source session can only read; a destination session can only read, `CREATE` and `APPEND`, and for flag sync `SELECT` and a `UID STORE` that adds or removes named flags, never `\Deleted` | Built | Scripted fake server, a 33-case quirks corpus, and a local Dovecot 2.3.21 |
| `mailsave-core::connection`: the phase pipeline and the use cases (connection test, folder list, inventory, certificate inspection, Legacy TLS diagnostic) | Built | 37 tests with a fake network, the scripted server and the in-process TLS servers |
| `mailsave-core::archive`: the `mailarc` v1 format, durable writes, journal, rebuild, verify, export, writer lock | Built | 179 tests, including crash-boundary and hostile-archive tests |
| `mailsave-update`: release lookup, checksum and signature check, self-replace | Built | 23 tests. Never run against a real release |
| `mailsave-core::backup`: plan (dry run), the copying engine, retries and reconnects, pause and cancel, verification, reports, the job use case | Built | 31 engine tests and 13 use-case tests against an in-memory account with a real archive; 18 tests that put the quirks corpus through the engine; the A02 corpus (1,023 messages) and a fault-injecting proxy against a local Dovecot 2.3.21 |
| `mailsave-core::jobs` and the job tables (application database version 3; version 4 adds `job_items` and `transfer_mappings` for restore; version 5 adds the flags last seen at the destination) | Built | State machine, queue, requests from another program, interrupted-on-startup: unit tests and tests on a real database file |
| `mailsave` CLI: `accounts add, list, test, edit, remove, pin, diagnose`, `folders [--inventory]`, `update`, `--json`, exit codes | Built | The real program run against in-process servers and a local Dovecot; see [command-line.md](command-line.md) |
| Desktop backup: the Backup flow, Jobs and Archives screens, and the backup, job and archive commands | Built | 3 command tests against an IMAP server inside the test (with a canary password, a slow server for pause, resume, waiting and cancel, and an archive damaged on purpose) and 13 new unit tests in the shell (56 in all); 172 UI tests (63 new) on fixtures written from those command tests; the real window driven under Xvfb against a local Dovecot 2.3.21, including a kill and a resume (below) |
| `mailsave` CLI: `backup [--dry-run]`, `verify [--rebuild-index]`, `jobs list, show, pause, resume, cancel`, `report [--format json or csv]`, `archives list, show` | Built | The real program against a small IMAP server inside the tests (every platform CI runs), against the local Dovecot, and killed with SIGKILL mid-backup |
| `mailsave-core::restore`: folder mapping, the plan (dry run), matching by content, safe `APPEND`, verification levels V1 to V4, equivalence signature v1, reports, the job use case, the checks of a migration | Built | 39 unit tests (14 on mapping, 8 on the signature); 20 engine tests and 6 use-case tests that back a real archive up from one in-memory account and restore it into another, with lost answers, refusals, a full mailbox, a server without `UIDPLUS`, a server that rewrites messages and one that drops keywords; 3 tests against a local Dovecot 2.3.21 through the real program |
| `mailsave` CLI: `restore [--dry-run]`, `migrate --archive`, and `jobs` and `report` for restore jobs | Built | The real program against two small IMAP servers inside the tests (8 tests, every platform CI runs) and against the local Dovecot (3 tests) |
| `mailsave-core::restore`, M4: a lost `APPEND` answer settled in the same run, continuing a stopped or killed restore job, flag sync, planned re-copies | Built | 20 more engine tests and 3 more use-case tests against in-memory accounts (lost answers that did and did not arrive, twice in a row, look-alikes, an unreachable server, pause, cancel, stop-now, a run dropped mid-`APPEND`, reruns, both kinds of UIDVALIDITY change, flag sync with every exclusion); 2 unit tests on the command rule |
| `mailsave` CLI, M4: `jobs resume` for restore jobs, `--sync-flags` and `--no-flag-sync`, flag sync on by default in `migrate` | Built | 5 new tests through the real program against the tests' own servers (12 in all), 4 tests that kill the real program in the middle of a restore, and 1 new test against the local Dovecot (4 in all) |
| `mailsave-core::restore::direct`, M5: direct migration through a bounded spool; `BackupLimits::run_byte_budget`; `StopSignal::child` | Built | 8 use-case tests against in-memory accounts (A31, reruns and flag sync, a full destination, a folder the destination refuses, a pause, a lost destination, mail left out by choice, a message deleted at the destination and starting over), and unit tests of the budget, the totals and the removal of spool files |
| `mailsave` CLI, M5: `migrate --direct`, `--spool-size`, `--start-over` | Built | 4 tests through the real program against the tests' own servers, 1 test that kills it at four moments, 1 test against Dovecot (A31 with the 1,023-message corpus), 3 unit tests of the summary |
| Desktop restore and migration, M5: the Restore and Migrate screens, restore jobs in the Jobs screen, and the commands `plan_restore`, `start_restore`, `get_restore_report`, `plan_migration`, `run_migration` | Built | 4 command tests against IMAP servers inside the test (with a canary password; a restore, a folder conflict, a full destination, a pause, migrations through an archive and direct, a stopped migration, refusals); 36 new UI tests fed with what those commands really answered. Not run in the real window |
| `xtask`: changelog, version, release, licences, `latest.json` | Built | 42 tests. A release cut was rehearsed in a throwaway copy |
| Desktop shell: Tauri window, navigation, settings, themes, update policy | Built | Ran as a real window under Xvfb |
| Desktop accounts: Accounts screen, the account and folder commands, one data folder with the command line | Built | 44 Rust unit tests and 3 command tests against in-process servers (with a canary password); 109 UI tests on fixtures written from real engine output; the real window driven under Xvfb against a local Dovecot (below) |
| CI, release and rollback workflows, install scripts | CI runs on every push; release and rollback written | Only the first job of a release has run, as a rehearsal (21 December 2026, see the open items below). The build, sign and publish jobs and rollback have **never run**. The new `mail-server` CI job (Dovecot and keyring tests) was written on 19 December 2026 and has not run on GitHub yet |
| IMAP client library choice | Decided | [ADR 0001](adr/0001-imap-client-library.md), from experiments against Dovecot 2.3.21 |
| TLS backends and security profiles | Decided | [ADR 0002](adr/0002-tls-backends-and-security-profiles.md), from about 50 connection cases on Linux |

Whole workspace on Linux, 21 December 2026, at the end of M5's restore and migration screens: `cargo fmt`, `cargo clippy -D warnings` and all tests pass. The numbers are in "Check results" at the end.

## M1 in detail

What a person can do today, in the desktop app's Accounts screen and from the command line ([command-line.md](command-line.md)):

- Save, list, edit and remove accounts. Passwords go to the operating system's credential store, or are asked for each time.
- Test a connection phase by phase (DNS, TCP, TLS, greeting, capabilities, sign-in, folder listing) and be told the phase that failed, why, and what to do.
- Choose Legacy TLS or Plaintext for one account, after an explicit acknowledgement; pin a certificate after seeing it; be stopped when a pinned certificate changes.
- List folders and count the mail in each, read-only. The desktop shows progress per folder and can stop the count.

Rules that are tested, not only written down:

- One connection attempt per test, with the account's profile. Nothing weaker is tried (SEC-1). The Legacy TLS diagnostic runs only when asked and sends no credentials.
- Every session is read-only, and each use case checks the command audit afterwards (AC-4, IM-11).
- A canary password appears in no output, no error, no report and no file of the data folder.
- The IMAP library's protocol logging cannot reach a log: `tracing`'s TRACE level is compiled out, and a test fails if that changes.

Open in M1:

- [x] **Desktop app.** The Accounts screen adds, edits, tests and removes accounts, pins certificates, runs the Legacy TLS diagnostic and lists and counts folders, all through the engine. What ran in the real window, on Linux, against a local Dovecot 2.3.21 with synthetic mail: adding a Plaintext account through the form (with the acknowledgement step, and with the credential store unavailable because the test machine has no Secret Service, so the session-only way out), the connection test passing, a restart that lost the session-only password and asked for it, and Count messages over seven folders. Screenshots: `docs/images/m1-*.png`. Certificate pinning, the Legacy TLS suggestion and the diagnostic were exercised by the command tests and the UI tests, not in the real window.
- [x] **One data folder.** The desktop resolves its folder with `resolve_data_dir` (same `MAILSAVE_DATA_DIR`) and keeps its settings in the engine's `SettingsStore`. An older `settings.json` is imported once and kept as `settings.json.imported`. Seen working: the command line listed the account the window had added in the same folder.
- [x] **The use cases are tied to one thread.** Decided: each desktop command runs its engine work on a dedicated thread that opens its own database handle and, for connections, a current-thread runtime; the result comes back over a one-shot channel. See `src-tauri/src/engine.rs`.
- [x] **The application lock.** The account and folder commands do not take it, because CLI-3 and DB-4 are about running jobs. Backup jobs take it (M2).
- [ ] **Microsoft 365.** An account can be saved; its connection test stops at sign-in and says that Microsoft sign-in arrives later (M5).
- [ ] **A13 is partly covered.** Invalid certificate and locked keyring have evidence. Quota, oversize, permission, expired OAuth and disk full belong to later milestones.
- [ ] **Windows and macOS.** Nothing of M1 has run there except what the first CI run covered (the TLS and account tests). The command-line tests and everything of the desktop half are new and unproven there: the real window, the operating system's credential store from the desktop, WebView2 and WKWebView rendering, and the engine thread per command.
- [ ] **The desktop with a real credential store.** The window was driven on a machine without a Secret Service, so only the "store unavailable, keep it for this session" path ran there. Saving into a real keyring from the desktop has not been seen.
- [ ] **The folder list is flat.** Folders are shown in the server's order, indented by depth, not grouped under their parents. A server that lists a child before its parent shows it out of place.
- [ ] **Ctrl-C during an inventory** is tested at the function that listens for it, not by interrupting the real program.
- [x] **Memory of an inventory.** The inventory now adds up each batch of metadata and keeps none of it, so it is bounded by one batch plus the folder's list of UIDs (fixed in M2). The backup planner does the same and was measured at 100,000 messages; `mailsave folders --inventory` itself was not measured.

## M2 in detail

What a person can do today, from the command line ([command-line.md](command-line.md) has real transcripts):

- Back an account up into an archive with `mailsave backup`, see first what it would do with `--dry-run`, and run it again to fetch only what is new.
- Pause with Ctrl-C or `mailsave jobs pause`, continue with `mailsave jobs resume`, cancel with `mailsave jobs cancel`.
- Check an archive with `mailsave verify`, read a job's report with `mailsave report` (text, JSON or CSV), and see what an archive holds with `mailsave archives show`.

And in the desktop app:

- **Back up** on an account: choose a new or existing archive and every folder or some, read the plan (nothing written), start it, follow it live, pause, cancel, stop now, resume, read the report and export it as JSON or CSV.
- **Jobs**: every job with its state; paused, interrupted and needs-attention jobs open to Resume.
- **Archives**: what each archive holds and whether it is complete; Open an archive made elsewhere; Verify with progress, damaged and missing messages listed apart.
- **Dashboard**: the latest jobs, and a banner for jobs that were interrupted, failed or need you.

How the desktop drives a backup ([ADR 0006](adr/0006-desktop-backup-commands.md); the long form is the module documentation of `src-tauri/src/backup.rs` and `runner.rs`): `plan_backup` makes the plan on a thread of its own and keeps it in Rust; the window gets a summary and the plan's ID. `start_backup` takes that plan back (once, and only within 30 minutes) and runs it with the engine's new `BackupService::backup_planned`, which runs a given plan instead of planning again, on a detached thread with a current-thread runtime. The job's states, "waiting" and progress go to the window as events; snapshots (`list_jobs`, `get_job`, `get_report`) are the truth. Pause and cancel go through the same `request_stop` as `mailsave jobs pause`, and also raise the job's own stop signal when this window runs it.

How a backup run flows (the long form is the module documentation of `mailsave_core::backup`):

1. **Plan.** Sign in, list the folders, and for each folder that can be opened: `EXAMINE`, list the UIDs, ask the archive (if it exists) which of them it holds, and sum the announced sizes of the rest. Nothing is written. This is the whole of a dry run.
2. **Queue.** The job waits for the application lock: one job runs at a time.
3. **Run.** For each planned folder: `EXAMINE` again (same UIDVALIDITY as planned?), list the UIDs again, ask the archive again. Known messages get their flags compared and updated. New messages that were in the plan are fetched with `BODY.PEEK[]`, one at a time; each is stored durably (bytes, then index row and journal line in one transaction) before the next is fetched.
4. **Close the folder.** Only a folder that was listed in full marks archived messages as gone from the server. Nothing is ever removed.
5. **Verify.** Read back every message this run stored and compare its SHA-256. Then the report.

Rules that are tested, not only written down:

- The source is only read. The report lists the commands sent; the tests also read the server's own session logs (Dovecot) and the test server's command list.
- A message is in the archive completely or not at all, whatever interrupts the run: a dropped connection, Ctrl-C, or `SIGKILL`.
- One message that cannot be fetched fails alone, with its reason; the job goes on (LG-2). That includes a message whose fetch drops the connection every time.
- A server that marks a fetched message as read despite `PEEK` stops the account after that one message (LG-8).
- Nothing resumes by itself (J-4). A job whose program died is shown as interrupted.

Measured on the development machine (Linux x64 virtual machine, debug build, loopback network, one run each, not a benchmark):

| What | Result |
|---|---|
| A02 corpus from Dovecot 2.3.21: 1,023 messages, 10.1 MB, 12 folders | Planned, copied and verified in about 3 seconds |
| 100,000 small messages (400 bytes each) from the tests' own server | 301 seconds (about 330 messages per second); peak resident memory of the program 54.6 MiB. The rerun, with nothing to fetch, took 18 seconds at 52.1 MiB |
| Planning (dry run) of a 100,000-message folder | 5 seconds; peak resident memory 23.9 MiB, against 22.7 MiB for a 1,000-message folder |
| Six messages of 16 MiB each | 13.6 MiB per second; peak resident memory 56.6 MiB, which is the 24.6 MiB baseline plus 2.0 times one message |

"Peak resident memory" is the kernel's high-water mark for the whole `mailsave` process (`VmHWM`), sampled until exit by `crates/mailsave-cli/tests/cli_backup_memory.rs`.

Checks run on 20 December 2026, Linux x64: see "Check results" at the end of this page.

Open in M2:

- [x] **The desktop backup screens.** What ran in the real window, on Linux, under Xvfb, against a local Dovecot 2.3.21 with 4,083 synthetic messages in 10 folders (a Plaintext account, password kept for the session only because the test machine has no Secret Service): the plan, with the Plaintext warning first; a backup started from that plan, paused part way and resumed to completion, verified at V4 for what each run stored; the report; a second backup into another archive killed with `SIGKILL` part way, shown after a restart as interrupted on the Dashboard and in Jobs, resumed (it first stopped as "needs attention" because the session-only password was gone, then completed once the password was entered in the connection test, with the 832 messages of the killed run counted as already there); and Verify, clean, then with one message file changed and another removed. The synthetic password was then searched for in the data folder, both archives, the app's standard output and its `MailSave.log`: it is in none of them. Screenshots: `docs/images/m2-*.png` (taken just before two cosmetic fixes: a notice about a pause that had already happened stayed on screen, and the Choose folder button sat lower than its field).
- [ ] **The system folder picker opened in the real window but could not choose a folder under Xvfb**: with no desktop session the GTK dialog stayed on "Recent" and its Open button stayed disabled. The path was typed into the field instead, which the window also offers. The export dialog (`export_report`) was not opened in the real window; the export itself is tested below the window (JSON, CSV, never over an existing file).
- [ ] **Closing the window during a backup does not ask first (J-3).** The process ends, the job is shown as interrupted at the next start and can be resumed; the archive stays consistent (seen in the real window with `SIGKILL`). The question "keep running or pause and quit" is not built.
- [ ] **No `job_warning` event.** Warnings are in the plan and the report. Nothing a backup does produces a warning that cannot wait for the report.
- [ ] **Verify cannot be stopped** once started, and has no queue: it reads the archive while a backup may be writing to it, which the archive allows (readers do not block the writer).
- [ ] **The desktop and the command line running backups at the same moment** has not been tried. Both take the same application lock, and two command-line programs were tested queueing behind each other; the desktop's own queueing (a second job waits and says so, and can be cancelled while it waits) is tested at the command layer.
- [ ] **A job's report after a kill shows "found 0"** for the folder that was being read, because the archive's scan of that folder never ended. The stored count is right. This is the engine's report-from-the-archive (ADR 0005), shown as it is.
- [ ] **Windows and macOS.** Nothing of M2 has run there. What needs proving is listed below.
- [ ] **A damaged or missing message file is not healed by a later backup.** The index says the message is archived, so it is not fetched again. `mailsave verify` reports it and says so. A repair command does not exist.
- [ ] **A message over the size limit is downloaded and thrown away on every run**, because the announced size cannot be trusted enough to skip the fetch (LG-4). The memory is bounded; the traffic is wasted.
- [ ] **Throughput is one message at a time, with three durable writes per message.** Fine for correctness, slow for a first backup of a very large mailbox on a slow disk. Batching index commits is a later optimisation.
- [ ] **The queue is first come, first served among programs that are still waiting.** Jobs cannot be reordered. A queued job whose program was killed is marked interrupted by the next program that takes the lock.
- [ ] **`mailsave archives list` knows only archives that a job on this computer wrote to.** There is no `archive_locations` table yet; `archives show <folder>` works on any archive.
- [ ] **Resume keeps the stored plan.** A job resumed more than 24 hours after it was planned, or after the account was edited, stops with "needs attention" and says to start a new backup, which loses nothing.
- [ ] **No diagnostic bundle** (J-5) and no `job_events` timeline. The report is the only export.
- [ ] **OAuth accounts** cannot be backed up: sign-in arrives in M5.
- [ ] **Not run against any server but Dovecot 2.3.21** and the tests' own servers. No real old server, no Gmail, no Microsoft 365.
- [ ] **The 100,000-message backup** is an `#[ignore]`d test run by hand once, not in CI.

What needs proving on Windows and macOS for M2:

- The whole of `cargo test --workspace`: the new tests use a TCP server inside the test process and temporary directories, and are expected to run, but have not.
- `fs4::available_space` for the free disk space of the plan (it wraps `GetDiskFreeSpaceEx` and `statvfs`).
- The archive thread and the application lock while a second `mailsave` waits in the queue (`LockFileEx` on Windows).
- Ctrl-C: the pause on the first press and the hard stop on the second are tested by sending `SIGINT` on unix only. Windows console control events go through the same `tokio::signal::ctrl_c`, untested.
- The kill tests (A10) use `SIGKILL` and are unix only. `TerminateProcess` on Windows has not been tried.
- The memory test reads `/proc` and is Linux only.
- `std::path::absolute` for the archive path stored with a job, with Windows drive letters and UNC paths.
- Live progress on one line uses a carriage return and an ANSI "erase line" on standard error; untested in the Windows console.
- The desktop backup: the job thread per backup, the system folder and save dialogs (`rfd`: the Windows and macOS dialogs are different code), WebView2 and WKWebView rendering of the new screens, and a window killed mid-backup.

Where the specification is wrong or underspecified, and what was built (the conservative reading each time):

| Point | Built |
|---|---|
| Section 4.2 says a backup verifies "object hashes" after a run, VF-1 says archives are "always verified at V4". Neither says whether that means the whole archive after every run | A run reads back and hashes what **it** stored (scope `this_run`, named in the report). `mailsave verify` checks the whole archive. Re-reading a 50 GB archive after a three-message rerun would be the wrong default |
| PL-4 says execution re-checks capabilities and that "changes that break the plan's assumptions need a replan", without saying which capability matters to a backup | The capability lists are compared and a difference is reported as a warning. A backup uses only the base protocol, so nothing is refused |
| PL-4 does not say what a plan's maximum age is | 24 hours, configurable in the engine |
| RR-2 and section 4.2 step 4: a later arrival "belongs to the next run". JB-3 lists "skips" among warnings | A later arrival is counted (`skipped`, `arrivedAfterPlan`) and is not a warning. A planned message that vanished is one |
| LG-8 says "the first message of each source folder" is checked. A message that is already read cannot show the problem | The check is repeated until the first **unread** message of the folder has been fetched and seen to stay unread |
| LG-2 against RL-6: a message whose fetch drops the connection every time. RL-6 alone would retry and then fail the job | After three retries on a connection that came up each time, that message fails alone and the job goes on. If the server is really gone, the next read fails at connecting and ends the job |
| IM-3 and LG-7: a server that sends no UIDVALIDITY at all | A value made up for that run alone is used, so the archive treats every message as new and matches it by content. The folder is fetched in full every run and the report says so |
| RL-4 says a message over the limit "fails visibly with its size". LG-4 says the announced size cannot be trusted | The message is fetched (and discarded as it arrives if it is over the limit), then reported as failed with the size the server announced, if it announced one |
| Section 11 lists `awaiting_credentials`; nothing says when a backup enters it | Not built. A backup that cannot get a password ends in `needs_attention` |
| CLI-2 has no exit code for "paused" or "cancelled" | 3 (needs you), as for an inventory stopped with Ctrl-C |
| J-1 says queued jobs "can be reordered". DB-4 has one lock for desktop and command line, which are separate programs | Jobs queue in start order across programs; reordering is not built |
| Section 11's job tables include `archive_locations`, `job_items`, `attempts`, `transfer_mappings`, `job_events` | A backup uses only `jobs` and `job_folders` ([ADR 0005](adr/0005-backup-jobs-and-test-hooks.md)). `job_items` and `transfer_mappings` arrived with restore (M3); the other three do not exist |
| AF-10 says a missing or damaged object "makes verification fail for that message". It does not say whether a later backup may fetch it again | It may not: nothing is repaired silently. Verify reports it; the person decides |
| Section 12 names the commands `plan_transfer`, `get_plan` and `start_job`, and has the window start a job from a plan without saying where the plan lives | `plan_backup` and `start_backup`. The plan stays in Rust under its ID; the window sends only the ID, so it cannot hand in a plan of its own. A plan is used once and refused after 30 minutes (the engine's own limit stays 24 hours); `get_job` returns the plan of a job. Recorded in section 12 as M2 additions |
| Section 12: `export_report` writes "to a chosen folder; never overwrites" | The system save dialog, opened from Rust, chooses a file; a file that exists is refused (`fileExists`) and left as it was. The window never names a path to write |
| Section 12: "only these commands and the native file picker" | Stricter: the window has no dialog permission at all. `choose_folder` opens the picker from Rust and returns the path; every path the window sends back is checked again (absolute, a real folder, a plain archive name, an existing archive has a manifest) |
| RL-8 asks for about four progress events a second per job | The engine already coalesces (`Coalescer`); the shell forwards each snapshot as `job_progress`. Verification progress is coalesced in the shell the same way |
| J-3 asks the window to ask on close whether to keep running | Not built (see above) |
| Section 6.2 lists `mailsave report <job> --format json|csv` but not what `--json` (the global flag) does with it | Without `--format`: text. With `--format`: the report itself. With `--json` as well: the usual object, carrying `report` or `csv` |

## M3 in detail

What a person can do today, from the command line only ([command-line.md](command-line.md) has real transcripts; [ADR 0007](adr/0007-restore-and-safe-append.md) says why it is built this way):

- Restore an archive into an account with `mailsave restore <archive> --to <account>`, and see first what it would do with `--dry-run`.
- Choose what goes where: `--folder`, `--root`, `--map`, `--no-role-mapping`, `--include-trash`, `--include-junk`, `--include-deleted`, `--only-present`.
- Migrate one account into another with `mailsave migrate <source> <destination> --archive <folder>.mailarc`: a backup, then a restore of that archive, as two jobs.
- Run either again: what is already at the destination is recognised by content and nothing is added twice.
- Read a restore's report with `mailsave report` (text, JSON or CSV).

How a restore run flows (the long form is the module documentation of `mailsave_core::restore`):

1. **Plan.** Open the archive read-only, sign in to the destination, list its folders and read each used folder's `STATUS`. Work out where each archived folder goes. Nothing is created or added. This is the whole of a dry run. A plan with a mapping conflict does not run.
2. **Queue.** The job waits for the application lock, like a backup.
3. **Per folder.** `CREATE` it if it is missing, open it with `EXAMINE` (never `SELECT`), and take its inventory.
4. **Per message.** Already restored by an earlier run and still there? Skip. Otherwise look for it among the destination's unclaimed messages by content. Found: record the match, leave the message alone. Not found: commit the intent, send one `APPEND`, record the server's answer, fetch the message back and record the level reached.
5. **Report.**

Rules that are tested, not only written down:

- **The destination is only read, given folders and given messages.** The destination session refuses every other command before it is sent. Checked three ways: the client's own audit in every report, the command list of the tests' own server, and Dovecot's session logs for exactly the sessions MailSave opened. No `SELECT`, `STORE`, `EXPUNGE`, `DELETE`, `COPY` or `MOVE` appears.
- **Nothing that was there is changed.** On Dovecot, every message a partly filled account held before a migration had the same UID, flags, date and bytes afterwards (read raw).
- **The intent is on disk before the `APPEND`, and an `APPEND` is sent once.** When the tests' server stores a message and cuts the connection before answering, the run stops as "needs attention", sends nothing more, and the next run adopts that message instead of adding it again: five messages, five `APPEND`s.
- **Multiplicity.** Three identical messages at the source and one at the destination means two are added.
- **No level is claimed that was not reached.** A message Dovecot changed (NUL to `0x80`) is reported as equivalent (V3), not exact; a restore with a failed message is not "fully verified".
- **The source is not contacted by a restore.** After a restore from a copied archive, Dovecot's log directory for the source user had no new session.
- **No secret** in any output or file of the data folder (canary passwords for both accounts).

Measured on the development machine (Linux x64 virtual machine, debug build, loopback, one run, not a benchmark): the A02 corpus (1,023 messages, 10.1 MB, 12 folders) was restored into an empty Dovecot account, each message fetched back and compared, in about 5 seconds.

Open in M3:

- [ ] **Windows and macOS: tests only.** CI run [50665855212](https://github.com/markcastle/mailsave/actions/runs/50665855212) on commit `2e56b0f` ran `cargo test --workspace` on `windows-latest` and `macos-latest` with 0 failures. That includes the restore engine and use-case tests and the eight end-to-end tests of `mailsave restore` and `mailsave migrate` against the tests' own IMAP servers (A24, A29, the lost answer, the refused message). Not run there: anything against Dovecot (A03, A04, A05 are Linux only), and the program used by a person at a Windows or macOS terminal.
- [ ] **One server product.** Dovecot 2.3.21 only. No Microsoft 365 (so A04's second half, V3 on a rewriting server, has evidence only from Dovecot's NUL rewrite and from an in-memory account that rewrites), no Gmail, no real server without `UIDPLUS`, with a quota, with `APPENDLIMIT`, or with `.` as its separator. Those paths are tested against the in-memory account and the tests' own server.
- [ ] **Equivalence signature v1 is the specification's proposal, implemented.** VF-3 says the final definition comes from spike 3 (Microsoft 365), which is still open. It does not include the body text, so "equivalent" does not prove the body is unchanged; the report says "equivalent is not exact".
- [x] **A restore job can be continued in place** (closed in M4): `mailsave jobs resume`.
- [x] **An `APPEND` with an unknown outcome is settled in the same run** where it can be (closed in M4). Still open: on a server where other mail arrives in the same folder at the same moment, a message can end as "uncertain" (several candidates, or more than 64 arrivals) and stays that way until a person looks or the job is continued.
- [x] **Flag sync** (closed in M4).
- [ ] **Matching does not use the Message-ID.** Candidates are found by size and internal date and confirmed by content; with no hints every unclaimed message is a candidate. MT-1 names Message-ID as a third hint. On a large destination folder whose sizes and dates all differ from the archive's, matching fetches nothing; on one with many same-sized messages it fetches each of them once per archived message of that size, which is correct and can be slow.
- [x] **The plan shows planned re-copies (MT-7)** (closed in M4): `toCopyAgain` in the estimate, and a line in the plan's text.
- [ ] **No faster "V2 only" run** (VF-2). Every added message is fetched back.
- [ ] **No desktop screens.** A restore started from the command line is in the same job list the desktop reads (same data folder). The engine refuses to read its report as a backup's or to resume it as a backup, with a sentence that says what to do instead. How the Jobs screen shows such a job has **not been looked at in the real window**. The restore types have no TypeScript bindings yet.
- [ ] **`transfer_mappings` and `job_items` have no tests of their own.** They are exercised through the engine and use-case tests (85% of the file's lines).
- [ ] **`migrate` needs `--archive` or `--direct`.** Section 6.2 lists `mailsave migrate <src> <dst>` with the archive implied. MailSave will not pick a place for a copy of a whole mailbox, and will not drop the backup without being told, so it asks which. `--direct` exists since M5.
- [ ] **A restore reads a whole message into memory**, up to `--max-message-size` (default 64M). Larger ones are reported, not sent.
- [ ] **Not measured:** memory of a large restore, a 100,000-message restore, a restore over a slow or flaky network.

Where the specification is underspecified for M3, and what was built:

| Point | Built |
|---|---|
| Section 9.5 says an unknown `APPEND` outcome is reconciled "before any retry" but M3's scope is "safe APPEND", with reconciliation named under M4 | In M3: the item became `needs_reconciliation` and the run ended. Since M4 it is reconciled in the same run; see "M4 in detail" |
| MT-1 lists size, Message-ID and date as candidate hints | Size and date; see above |
| A24 says "explicit resolution required" for collisions, without saying whether two folders may be sent to one destination on purpose | Two `--map` rules naming the same destination are the person's decision and are accepted; a collision MailSave would cause by itself (case, Unicode look-alikes, the separator inside a name, a parent that cannot hold folders) stops the plan |
| PL-5: messages marked `\Deleted` are skipped "unless the user includes them". It does not say what flag they get | With `--include-deleted` they are restored **without** `\Deleted`: the destination rule allows nothing that would mark a message for deletion. `\Recent` is never sent either |
| MT-5: metadata differences of a matched message "are reported" | Counted per folder and in the totals (`matchedWithDifferentMetadata`); the message is left as it is |
| VF-2: "the app learns whether the server is byte-preserving from the first verified messages" | Every added message is fetched back, so nothing is inferred; the report labels the server `yes`, `mostly`, `no` or `unknown` from what actually came back |
| Section 11's `attempts` and `job_events` tables | Not built. `job_items` records the state and a count of attempts per message |
| CLI-2 has no exit code for "a mapping needs a decision" or "an outcome is unknown" | 3 (needs you) for both |
| Journey 4.4 does not say whether a migration is one job or two | Two: a backup job and a restore job, each with its own report. The restore does not start unless the backup completed and verified clean |

## M4 in detail

What changed for a person, from the command line only ([command-line.md](command-line.md) has a real transcript; [ADR 0008](adr/0008-reruns-reconciliation-and-flag-sync.md) says why it is built this way):

- **A dropped connection while a message is being added no longer stops the restore** in the common cases. MailSave connects again, waits a moment, and looks. If the message arrived it is adopted and not sent again; if it did not, it is sent once more.
- **A stopped restore can be continued** with `mailsave jobs resume <job>`: after Ctrl-C, after "needs attention", and after MailSave was killed in the middle of adding a message. Same job, same plan, one report.
- **A migration rerun syncs flags** of the messages MailSave added. `--no-flag-sync` turns it off; a plain `restore` does it only with `--sync-flags`.
- **The plan says how many messages would be copied again** because they have gone from the destination, and how many flags would be updated.

```mermaid
flowchart TD
    A[APPEND sent] --> B{Answer?}
    B -- OK --> C[Recorded, fetched back, level recorded]
    B -- NO --> D[Failed with the reason]
    B -- "none: connection lost" --> E[Marked unknown on disk,<br/>wait, reconnect, look above the boundary]
    E -- found once --> F[Adopted: not sent again.<br/>Counted apart, run ends with warnings]
    E -- "not found, first send" --> A
    E -- "not found, second send" --> G[Needs attention: outcome unknown]
    E -- "several look-alikes" --> H[Unresolved; the run goes on,<br/>the job ends as needs attention]
    E -- "server unreachable" --> G
    G --> I[mailsave jobs resume looks first]
```

Rules that are tested, not only written down:

- **A message is never sent on a guess, and never three times.** After a lost answer MailSave looks before it sends again, and sends at most twice. Through the real program: a server that stores the message and cuts the connection gets five `APPEND`s for five messages; one that drops the message gets six, and each message is there once.
- **A kill in the middle of an upload leaves no duplicate.** The real program was killed with `SIGKILL` just before an `APPEND` left and just after the server took it. From MailSave's record the two look the same. Continuing the job, or restoring again, left every message at the destination exactly once in both cases, and after two kills in a row.
- **Flag sync touches only what MailSave added and nobody changed.** On Dovecot: a message MailSave added followed the source; a message that was in the account before had the same UID, flags, date and bytes afterwards although the source had other flags for it; a message somebody flagged at the destination was skipped and counted. The source account was byte for byte and flag for flag as before, and its sessions sent only reading commands.
- **No flag change can mark a message as deleted or replace its flags.** The driver refuses a `STORE` without `UID`, one that replaces the list, and one that names `\Deleted`, on every session. Dovecot's own session logs of the flag sync runs show only `UID STORE` with `+FLAGS.SILENT` or `-FLAGS.SILENT`, and none naming `\Deleted`.
- **A run that was not asked to sync flags still may not send `SELECT` or `STORE`.** The strict rule of M3 holds for it, and the M3 tests that check it are unchanged.
- **A continued job does not forget or inflate.** Its report counts what the job did before the stop as what it was, and a message that was accepted but not yet checked when the stop came is checked by the continued run.
- **An unresolved message never ends as "completed"** (JB-3): the job is "needs attention".

Open in M4:

- [ ] **Windows and macOS: tests only.** CI run [50704259594](https://github.com/markcastle/mailsave/actions/runs/50704259594) on commit `766a16d` ran `cargo test --workspace` on `windows-latest` and `macos-latest` with 0 failures. That includes the engine and use-case tests of this milestone and the end-to-end tests of `restore`, `migrate` and `jobs resume` against the tests' own IMAP servers (A08, A09, A28, resume). Not run there: anything against Dovecot (A06, A11 and the Dovecot half of A22 and A28 are Linux only), the kill tests (they run in the Linux `mail-server` job only), and the program used by a person at a Windows or macOS terminal.
- [ ] **One server product.** Reruns, flag sync and both UIDVALIDITY changes ran against Dovecot 2.3.21. A lost `APPEND` answer cannot be provoked on Dovecot from a test, so A08, A09 and A10 have evidence from the tests' own IMAP server, from in-memory accounts and from real kills, not from a real server losing a real connection.
- [ ] **An adopted message is treated as "was already there".** MailSave never heard the server confirm it, so it is cautious: the message is counted apart and its flags are never synced later. After a continue, an adopted message of the first part is counted under "found already there" in the whole-job report.
- [ ] **The queue cannot be reordered** (J-5 says "reorderable when idle"). Jobs run in the order they were started. Not built.
- [ ] **No `mailsave jobs retry`** (section 6.2 lists it). A failed message is tried again by running the restore again or continuing the job. Not built.
- [ ] **`jobs pause` and `jobs cancel` from another terminal were not tested for restore jobs through the real program.** They use the same request mechanism as for backups, which is tested there; for restores, pause and cancel are tested at the engine and use-case layers and Ctrl-C is not tested at all (a child process's signal handling is not driven by the tests).
- [ ] **Connection limits and backoff across jobs** (the rest of A15) are as in M2: one job at a time, one connection per job.
- [ ] **A dry run of `migrate` plans the restore from the archive as it is**, so flag changes and new mail the backup would bring are not in its numbers. The real run plans after the backup and is right.
- [ ] **Flag sync reads the flags of the messages to change in batches and then changes them one by one.** Not measured on a large mailbox with many changed flags.
- [ ] **Messages restored before M4 have no record of the flags last seen at the destination.** Flag sync falls back to the flags that were set, so on a server that dropped a keyword such a message is reported as changed by somebody else and left alone.
- [x] **Desktop screens** and TypeScript bindings for the restore types: built in M5, see "M5 in detail".

Where the specification is underspecified for M4, and what was built:

| Point | Built |
|---|---|
| 9.5 step 5: "exactly one match is adopted, none allows a retry" does not say how often | One more send, after looking. A second lost answer with the message still absent ends the run as "needs attention" |
| 9.5 does not say what an adopted message is afterwards | Recorded as matched, not created: never flag-synced, reported apart, and the run ends "with warnings" |
| FS-1: "on by default for migration reruns, switchable in the plan" | On for `migrate`, off for `restore`; `--no-flag-sync` and `--sync-flags` |
| FS-2: "the app stores the flags it last set" | It stores both what it set and what the server showed afterwards, and compares against the second, so a server that cannot keep a keyword is not mistaken for a person |
| FS-1 does not say what happens to a message marked `\Deleted` at the source | Not followed (FS-3 forbids setting `\Deleted`); the destination copy stays as it is |
| A14: "the open intent reconciles on resume" | A pause finishes the message in hand, so no intent is open. "Stop now" lets an `APPEND` that is on its way finish and skips its read-back, which the continued job does. An intent is only left open by a kill, and reconciles on resume |
| A09: "retried or surfaced" | Retried once after looking; surfaced after that |
| J-4 does not say whether a continued job gets a new report | One report for the whole job, with a note that it was continued |

## M5 in detail

M5 is "direct mode, full UI, OAuth". **Direct mode** is built in the engine and on the command line, and the **restore and migration screens** are built in the desktop app (further down). Microsoft 365 sign-in is not started. [command-line.md](command-line.md) has a real transcript and [ADR 0009](adr/0009-direct-migration-through-a-spool.md) says why it is built this way.

What a person can do now:

- **Migrate without an archive:** `mailsave migrate "Old" "New" --direct`. The mail passes through a small temporary store (the spool) under MailSave's own data folder, at most 2 GiB at a time unless `--spool-size` says otherwise, and each message file is removed once the message is safely at the destination. The program says before and after that no backup results.
- **Run it again** for mail that arrived later: only new mail is fetched and added, and flags follow the source as in a migration via archive.
- **Stop it, lose the connection, or have it killed**, and run the same command again: what was fetched and not delivered goes first, nothing is fetched or added twice.
- **`--start-over`** forgets the spool, for the one thing direct mode cannot do by itself: copy again a message that was deleted at the destination after it was migrated.

How it is built: a direct migration runs the ordinary backup job and the ordinary restore job in rounds. It adds no IMAP command and no rule about mail, so everything the two engines promise holds here.

What the tests show:

- **A31, three ways.** The same mailbox migrated via archive and directly gives the same destination, message for message, flag for flag and date for date, and the same totals: against in-memory accounts (12 messages, 4 rounds), through the real program against the tests' own servers, and through the real program against Dovecot 2.3.21 with the 1,023-message corpus (12 rounds with a 256 KB spool; both destinations read by raw IMAP and compared; 1,023 `APPEND`s counted in the server's own log; the source's log shows reading commands only).
- **SP-2.** After a clean run no message file is left in the spool. A message the destination refused, the mail of a folder the destination would not create, and what a full destination or a lost connection left undelivered keep their files, and the next run delivers them before fetching.
- **The bound.** No run stored more than the spool size in the in-memory test (messages of equal size). A run may exceed it by less than one message.
- **A10 for direct mode.** The real program was killed with `SIGKILL` in a second round after a message file was written, after its index entry was committed, before an upload left and after the destination took one. Running the command again ended each time with every message at the destination exactly once and nothing left in the spool.
- **A17.** The canary passwords of both accounts are in no output and no file of the data folder after direct migrations, the spool included.

Open in M5's direct mode:

- [ ] **Linux only so far.** These tests have not run on Windows or macOS.
- [ ] **One server product.** Dovecot 2.3.21.
- [ ] **A message deleted at the destination after it was migrated is not copied again by a plain rerun.** Its file is gone from the spool. The rerun reports it as not migrated and names `--start-over`. After starting over, messages found at the destination count as "already there", so flag sync no longer follows them.
- [ ] **Trash, Junk and messages marked deleted are fetched and then dropped** when the choices leave them out. It costs time, not correctness.
- [ ] **Every round is two jobs in `mailsave jobs`.** A large mailbox makes a long list. There is no single "migration" job with one report; the command's summary adds the rounds up, and `mailsave report` works per job.
- [ ] **`--dry-run` with `--direct` shows the source side only.** Where folders go is worked out when the first round is delivered.
- [ ] **The "no room" ending was not provoked on a real full disk.** The budget arithmetic has unit tests.
- [ ] **Not measured:** a mailbox larger than about 10 MB, the time each round spends reading the spool's index, memory.
- [x] **Desktop screen:** the Migrate screen offers direct mode (below).
- [x] **Windows.** The first CI run on Windows overflowed the main thread's 1 MB stack in four direct-migration tests. The backup and restore futures inside a direct migration are now on the heap, and the command line and the desktop engine run their work on a thread with an 8 MiB stack. Reproduced and checked on Linux with `ulimit -s 1024`, `512` and `256`.

Where the specification is underspecified for direct mode, and what was built:

| Point | Built |
|---|---|
| "Bounded" spool: no size given | 2 GiB by default, `--spool-size` to change it, lowered to the free space beyond a 256 MiB reserve |
| SP-2 "durable final state" | A place at the destination on record, and for a message MailSave added, fetched back and checked (V2 or better). Acknowledged-only keeps its file |
| "Equivalent reports" (A31) | The totals of the direct migration's summary equal the totals of the restore report of a migration via archive |
| Whether direct mode is one job | Each fetch and each delivery is an ordinary job |

### The restore and migration screens

[ADR 0010](adr/0010-desktop-restore-and-migration-commands.md) says how the window drives them. In short: the window starts the same jobs the command line starts, and a migration is those jobs one after the other, not a job of its own.

What a person can do in the desktop app now:

- **Restore an archive** from the Restore screen, the Dashboard, or "Restore from this archive" on the Archives screen. Choose the account to restore into, every folder or some, and where folders go: under a new folder, to the destination's own Sent, Drafts and Trash, or by rules. The plan shows each folder, where it lands, whether it exists, and what the destination cannot do (no UIDPLUS, same mailbox as the source). Making the plan only reads.
- **Be stopped before a collision.** When two folders would land in one, the plan says which, and Start is refused until the rules are changed and a new plan made (A24 in the window's commands).
- **Follow, pause, continue and cancel a restore**, and read its report: per folder, every message not restored with its reason, the verification levels really reached, the commands sent. Save it as JSON or CSV.
- **Migrate** from the Migrate screen: through an archive that is kept, or directly. The window names the running step and shows that step's job. A migration run again copies only what is new.
- **See restores in Jobs** next to backups, and resume one that stopped or needs attention.

| | |
|---|---|
| ![The plan of a restore: a Plaintext warning, the estimate, two notes to read, and where each folder goes](images/m5-restore-plan-preview.png) | ![The plan of a migration: the source side and the destination side](images/m5-migration-plan-preview.png) |
| The restore plan | The migration plan |

These two pictures are the real screens in a browser, fed with answers recorded from the commands by the tests. They are **not** the real window.

What the tests show (`src-tauri/tests/transfer_commands.rs`, against small IMAP servers inside the test, and the UI tests):

- **The whole journey with a canary password (A17):** plan, start, progress events, report, export, plan again (nothing left to add), a conflict, a full destination, migrations through an archive and directly, a rerun, starting over, a stopped migration. The canary is in no answer, error, event or exported file, and in no file of the data folder.
- **A full destination** stops the restore as "needs attention" with nothing added; the same job is resumed once there is room and adds every message once.
- **A pause** takes effect after the message in hand; the continued job ends with every message at the destination exactly once.
- **The destination rule:** the destination servers saw no command outside reading, `CREATE`, `APPEND` and flag sync's `STORE`.
- **Screens against real answers:** the UI tests render what the commands really returned (`ui/src/test/fixtures/transfer.json`, written by the Rust test), so a changed answer breaks a screen test.

Open for the screens:

- [ ] **Never run in the real window.** Everything above ran below the window (the commands) and above it (the screens in jsdom and once in a browser). Nobody has pressed these buttons in the Tauri app. A19 stays "part" until that is done.
- [ ] **Linux only.**
- [ ] **A migration's plan shows the destination side only when the archive already holds that source's mail.** The first run through a new archive, and direct mode, show the source side only. The migration plans each half when its turn comes.
- [ ] **A migration has no row of its own in Jobs** and no single report. Its jobs are listed one by one; in direct mode that is two per round.
- [ ] **Pausing a migration's running job ends the migration.** It is continued by running the migration again from the Migrate screen, not from Jobs.
- [ ] **A restore's plan is not shown again in the job's detail** once it runs. The report is.
- [ ] **The direct spool size cannot be chosen in the window** (the engine's 2 GiB default, lowered when the disk is short).
- [ ] **Report export from the window** opens the system's save dialog, which the tests replace. It ran at the command layer only.
- [ ] **No usability walkthrough.**

Still to do in M5: a run of these screens in the real window, the usability walkthrough, and Microsoft 365 sign-in (A04 for Microsoft 365, A18), which needs a registered Microsoft app and a test mailbox from the owner.

## Open items for M0

- [x] Create the GitHub repository and push. CI runs on every push. A release rehearsal ran on `main` on 21 December 2026 ([run 50698121731](https://github.com/markcastle/mailsave/actions/runs/50698121731), commit `6e3fa42`): the prepare job chose the version, cut the release commit in the runner and wrote the notes, and pushed, built and published nothing. The build, sign and publish jobs and the rollback workflow have still never run.
- [ ] Generate the updater signing key and put the public half in `src-tauri/tauri.conf.json` and `crates/mailsave-update/src/signature.rs` (one command, `scripts/setup-updater-key.sh`, or `scripts\setup-updater-key.ps1` on Windows; see [developing.md](developing.md#the-updater-key)). Until then nothing can be released and `mailsave update` refuses to install. The script was run on 21 December 2026 in a throwaway copy with a stand-in for `gh` and a key that was then deleted: both files got the same key, the Release workflow's own check accepted them, `tauri signer sign` signed with that key and an empty password, the `mailsave-update` and `mailsave-cli` tests passed with a real key in place, and a second run refused to replace the key. It has not been run against GitHub's real secret store, and `shellcheck` was not available where it was written, so CI's lint job is its first run. The Windows script was written on 22 December 2026 and run the same way under PowerShell 7.4 on Linux, where the stand-in received the key byte for byte and a refused secret put the files back. That run also showed that a key with a line break after it is refused by `tauri signer sign`. The first run on Windows, in CI's `key-setup` job, then caught Windows PowerShell 5.1 putting a byte order mark in front of the key on its way to `gh`; the script now lets Windows hand `gh` the file itself, and runs on Windows only.
- [ ] First pre-release, then a second one that the first finds and installs (acceptance test A32).
- [ ] Run the test suite on Windows and macOS. macOS passed on the first CI run (19 Dec 2026). Windows found a real bug in the journal writer, now fixed; the first full green run of `cargo test --workspace` on Windows and macOS recorded on this page is CI run [50665855212](https://github.com/markcastle/mailsave/actions/runs/50665855212) on commit `2e56b0f` (20 Dec 2026). The tests that need a real server, a real keyring or a real window still run on Linux only.
- [ ] Prove the vendored OpenSSL build on Windows (static C runtime) and macOS (universal). The CI job is in `spikes/legacy-tls/ci/`.
- [ ] Spike 3, rewrite behaviour against Microsoft 365: needs a test mailbox and an Entra app registration.
- [x] Spike 4, keyring backends: [ADR 0003](adr/0003-credential-storage.md). Linux measured; Windows and macOS still to be run in CI.
- [ ] Add `cargo deny` beside `cargo audit` (spec SE-9).
- [x] Generate the TypeScript types from Rust instead of writing them by hand (spec section 12). `ts-rs` writes `ui/src/api/generated.ts`; a test fails when it is stale. The settings, update and About types moved too.
- [x] Pick one `rustls` crypto provider for the workspace: `ring`, chosen explicitly. rustls has since deprecated it; see the decisions below.

## Decisions waiting for the owner

- **Name checks.** UKIPO, EUIPO and domain checks for "MailSave" have not been done (N-3).
- **Which rustls crypto provider replaces `ring`?** rustls has deprecated the `ring` provider that [ADR 0002](adr/0002-tls-backends-and-security-profiles.md) chose. The upstream default, `aws-lc-rs`, needs extra build tools on Windows and changes the licence list. *Recommendation:* stay on `ring` until the Windows build of the legacy backend is proven in CI, then decide both at once.
- **OpenSSL 4.** `openssl-sys` 0.9.119 and later move the vendored build to OpenSSL 4 without saying so. The workspace pins the last releases that build OpenSSL 3.5 (ADR 0002). *Recommendation:* keep the pin; treat OpenSSL 4 as a new decision that needs the whole old-server matrix run again.
- **Exit code for a connection that needs a decision.** The command line returns 3 ("needs you") when a connection stops for something only the person can settle (a certificate to review, a security profile to choose, a password to enter) and 2 for every other failure. CLI-2 does not say which of the two a failed connection test is. *Recommendation:* keep it; it lets a script tell "try again later" from "ask a person".
- **Should a backup verify the whole archive after every run?** Today a run verifies what it stored, and `mailsave verify` checks everything. *Recommendation:* keep it, and add a setting later for people who want the full check each time. A full check reads every byte of the archive.
- **Should a backup re-fetch an archived message whose file is damaged or missing?** Today it does not: the archive is never repaired silently, and `mailsave verify` says so. *Recommendation:* add an explicit `mailsave verify --repair-from <account>` later, which fetches only the damaged messages and says what it replaced. Not automatic.
- **Is a mail arrival during a backup a warning?** Today it is counted and reported but the job is still "completed". *Recommendation:* keep it. A warning on every backup of a busy mailbox would teach people to ignore warnings.
- **A server that sends no UIDVALIDITY.** Today the folder is fetched in full on every run and matched by content. The alternative is to refuse the folder. *Recommendation:* keep it: slow is better than no backup, and the report says why it is slow.
- **How long may a plan be used?** 24 hours in the engine; the desktop refuses a reviewed plan after 30 minutes and asks for a new one. *Recommendation:* keep both.

Decided on 19 December 2026:

- **`\Recent`.** Stored in the archive exactly as the server sent it, and ignored whenever flags are compared, so a rerun never records a flag change that is only `\Recent` coming or going. Built and tested in M2.
- **RL-5's 30 seconds.** A limit on the whole command for commands with one short answer, and on silence between two pieces for the two listings that grow with the mailbox (`LIST` and the UID list). This is how the adapter behaves; the specification's wording should follow.
- **A server that does not confirm `[READ-ONLY]` on `EXAMINE`.** The folder is read anyway, because `EXAMINE` cannot change it, and the plan and the report both say that the server did not confirm it. Built and tested in M2.
- **Diagnostic handshake.** Allowed only as an explicit "Diagnose" action. The connection test never tries weaker settings by itself.
- **macOS install script.** Keeps clearing the quarantine flag after its checksum check, as Task Rail's does.

## Acceptance tests

No acceptance test that needs a real mail server has been run on Windows or macOS. What has evidence today, on Linux x64 unless a row says otherwise:

| Test | Evidence | Layer | Not covered |
|---|---|---|---|
| A01 Two accounts on one server | Passed against Dovecot 2.3.21 | IMAP adapter, and the real `mailsave` program | Desktop with two accounts on one server: not run |
| A02 Back up 1,000+ synthetic messages | Passed against Dovecot 2.3.21: 1,023 messages in 12 folders (nested, empty, Unicode names), repeated Message-IDs, identical bytes in one folder and across folders, attachments, flags and keywords, bare LF, NUL, 8-bit headers, no final newline, a 5,000-character line, messages of 1 to 5 MiB. Every occurrence, exact bytes (SHA-256 and byte for byte, read from the `.eml` files), flags, internal dates, folder names and multiplicity match what a raw IMAP fetch returns. Dovecot itself rewrites two of them on delivery (bare LF, NUL); for those the expected bytes are what the server returns | Engine and real program against Dovecot. Also the engine against an in-memory account, and the real program against the tests' own server | Any other server product. Windows and macOS |
| A03 Restore from a copied archive, source offline | Passed against Dovecot 2.3.21: the archive directory of the 1,023-message corpus was copied, then opened, verified and restored into another account by a MailSave with its own data folder that had no source account. The destination matched the source folder by folder (count, SHA-256, flags, internal dates). Dovecot's session logs show no session of the source user during it | The real program against Dovecot | "A second machine" was a second data folder on the same machine. The source server was running; it was not contacted. Windows and macOS |
| A04 Migrate to an empty byte-preserving target (Dovecot half) | Passed against Dovecot 2.3.21: `mailsave migrate` of the 1,023-message corpus (12 folders, Unicode and nested names, repeated messages, messages to 5 MiB) into an empty account. Per folder the counts, SHA-256 hashes, flags and internal dates match what a raw IMAP fetch of the source returns; all 1,023 reported V4. A second run added nothing | The real program against Dovecot; the engine against in-memory accounts | Microsoft 365 and V3 there (M5). V3 has evidence from one message Dovecot rewrites and from an in-memory account that rewrites every message |
| A05 Migrate to a partly populated target | Passed against Dovecot 2.3.21: the destination already held one of two identical messages, another message of the archive under different flags, and mail and a folder of its own. 3 added, 2 recognised by content; two copies of the repeated message afterwards; every earlier message kept its UID, flags, date and bytes; the server's log shows only reading commands, 1 `CREATE` and 3 `APPEND`s | The real program against Dovecot; the same against the tests' own server; the engine against in-memory accounts | A destination with thousands of messages. Other servers |
| A06 Rerun adds only what is new | Passed against Dovecot 2.3.21: a second migration with nothing changed sent no `APPEND` (M3); after one message arrived at the source, the rerun sent exactly one `APPEND` (read from the server's log) and reported 1 added, 4 already restored | The real program against Dovecot and against the tests' own server; engine against in-memory accounts | Other servers. A large mailbox |
| A07 Drop the network mid-FETCH | Passed: a proxy in front of Dovecot cut one connection in the middle of a message, stalled the next and ended the third early. All 30 messages were stored with the right bytes, and every message's `\Seen` on the server was as before | Engine against Dovecot through a fault-injecting proxy; the real program against the tests' own server cutting a connection mid-message; engine against an in-memory account | A real flaky network. Windows and macOS |
| A08 `APPEND` answer lost after the server committed | Passed: the tests' server stored the second message and cut the connection. The same run reconnected, found the message and adopted it: five messages, five `APPEND`s, each message there once, job "completed with warnings", report says one was "found there after an upload whose answer was lost" | The real program against the tests' own server; engine against an in-memory account (also: server unreachable afterwards, look-alikes, a later run) | A real server losing a real connection. Dovecot |
| A09 Disconnect before the server accepts `APPEND` | Passed: the tests' server dropped the second message and the connection. The run looked, did not find it, and sent it once more: six `APPEND`s, five messages, each once, "completed" with a note. Lost twice in a row: no third send, the job "needs attention", `jobs resume` finished it | The real program against the tests' own server; engine against an in-memory account | As A08 |
| A10 Kill the process (backup part) | Passed: the real program killed with `SIGKILL` after an object write, after an index commit, in the middle of a folder, and twice in a row. Each time the archive opened and verified, the job showed as interrupted with a report built from the archive, and the next run or a resume completed it with every message stored exactly once. The desktop app killed with `SIGKILL` mid-backup: interrupted after the restart, resumed, every message once | Real program, unix; the real window once, by hand | "After intent, after server OK": there is no `APPEND` yet. Windows |
| A10 Kill the process (restore part: after intent, after server OK) | Passed: the real program killed with `SIGKILL` after the intent was written and before the `APPEND` left, and after the server accepted the message and before that was recorded. The job showed as interrupted with one message unresolved and nothing claimed as verified. `jobs resume`, or a new `restore`, left all nine messages at the destination exactly once; also after two kills in a row | Real program against the tests' own server, unix; engine and use case against in-memory accounts | Windows. Dovecot. The desktop app |
| A11 Source or destination UIDVALIDITY changes | Passed against Dovecot 2.3.21: a destination folder deleted and made again (new UIDVALIDITY, checked) with the message put back by hand: nothing added. The same folder made again empty: the message copied once. A source folder deleted and made again with the same message: not copied again | The real program against Dovecot; engine against in-memory accounts | A change in the middle of a run on a real server (in-memory only) |
| A12 Server rewrites content | Passed: a message Dovecot changes on delivery (NUL to `0x80`) is reported as equivalent (V3), never exact; an in-memory server that rewrites every message gets no V4 at all, and the report shows the level reached | The real program against Dovecot (one message); engine against an in-memory account | Microsoft 365 or another server that rewrites ordinary mail |
| A13 Clear errors (subset) | Invalid certificate: passed. Locked or missing keyring: passed, the account falls back to asking each time and says why | Engine with fake and in-process servers; real program for certificates; headless GNOME Keyring for the store | Quota, oversize, permission, expired OAuth, disk full |
| A14 Pause and cancel during an upload | Passed: after a pause or a cancel no further `APPEND` was sent, no intent was left open, and nothing that was added was removed. The paused job was continued under the same ID with its stored plan and sent only what was left. "Stop now" during an `APPEND` let that `APPEND` finish, recorded it as acknowledged only, and the continued job checked it | Engine and use case against in-memory accounts; `jobs resume` through the real program after "needs attention" and after a kill | Ctrl-C and `jobs pause` on a running restore through the real program. The desktop |
| A15 Queue and one runner (part) | A second `mailsave backup` started while one runs waits and then runs; two jobs started together in one program run one after the other in start order; a job cannot be resumed while another program runs jobs. In the desktop commands a second backup waits, says so (`waitingBehind`), refuses Pause while it waits and can be cancelled. A restore started while another job holds the lock waits, says so, and then runs (use-case test) | Real program (two processes, backups), engine, desktop commands | A queued restore through the real program. Reordering the queue (not built). Desktop and command line together. Connection limits |
| A19 Wizard, progress, pause and resume, report export (part) | The backup flow, live progress, pause, resume and the report ran in the real window; export ran at the command layer. The restore and migration flows, a restore's progress, pause, resume, report and export ran at the command layer and in the UI tests, not in the real window | Real window on Linux, once, by hand (backup only); desktop commands; UI tests | The restore and migration screens in the real window, export from the real window, archive reopen, Windows and macOS |
| A16 Hostile archives (part) | Passed | Archive tests | The rest of A16 |
| A17 Canary secrets (part) | A canary password is in no output, error, report or data-folder file, and in no tracing event; in no response, error or event of any desktop command, the backup, restore and migration commands and their events included. After a backup it is also in no file of the application database folder (job records, plans, reports) and in no file of the archive. After the real-window run, the synthetic password was in no file of the data folder, the archives, the app's standard output or its `MailSave.log` | Engine, real program, desktop commands (below the window), the real window once | Other platforms' log folders |
| A20 Memory bounds (part) | Passed: planning a 100,000-message folder costs 1.2 MiB more than a 1,000-message one; six 16 MiB messages cost twice one message on top of the baseline; a full 100,000-message backup peaked at 54.6 MiB (run by hand) | Real program, peak resident memory from the kernel, Linux | "UI stays responsive": no desktop backup yet. Windows and macOS |
| A21 Source changes during a job (restore part) | Passed: mail a backup adds to the archive after a restore's plan was made is left for the next restore; the run handles exactly the inventory its plan captured, and the next restore adds the late message | Engine against in-memory accounts | Through the real program. On a real server |
| A21 Source changes during a job (backup part) | Passed: mail added, flagged and deleted on Dovecot between runs: only the two new messages were fetched, one flag update recorded, the deleted message kept and marked as gone. Arrivals, deletions and a renumbered folder between plan and run, and a folder renumbered during a run: each handled as section 9.6 says and reported | Engine against Dovecot (between runs); engine against an in-memory account (during a run) | Renames. Changes during a run on a real server |
| A22 Command audit (part) | Sessions sent only `CAPABILITY`, `LOGIN`, `AUTHENTICATE`, `NAMESPACE`, `LIST`, `EXAMINE`, `UID FETCH`, `NOOP`, `LOGOUT`. For backups this is checked three ways: the client's own audit in every report, the command list of the tests' server, and Dovecot's own session logs, read by the tests for exactly the sessions MailSave opened. Only `BODY.PEEK[]` is ever asked for | Engine, real program, Dovecot | For a destination: only reading commands, `CREATE` and `APPEND` were sent, never `SELECT`, checked the same three ways during restores and migrations; matched existing messages unchanged (A05). For a run that syncs flags (M4): on top of those only `SELECT` and `UID STORE` with `+FLAGS.SILENT` or `-FLAGS.SILENT`, none naming `\Deleted`, read from Dovecot's session logs; a run with nothing to sync sent neither. Not covered: other servers |
| A23 Corrupt and missing objects (part) | Passed: one stored message altered and another removed; `mailsave verify` names each, as CORRUPT and MISSING with its path, counts the archived messages affected, changes nothing and exits with code 2. The desktop's Verify lists them under Damaged and Missing and says MailSave repairs nothing, in the command tests and in the real window | Archive tests; real program; desktop commands; the real window; restore engine | Restore: with one stored message altered and another removed, the restore reports both as not restored with their reason, restores the rest, and is not "fully verified". Engine test against in-memory accounts only, not through the real program |
| A24 Mapping collisions | Passed: a `/` to `.` separator change is converted; a name containing the destination's separator, folders that differ only in case or in Unicode normalisation, a parent that cannot hold folders, and a destination that exists and cannot be opened are each a named conflict with the `--map` that settles it, and a plan with a conflict writes nothing. Through the real program: two folders differing only in case stop a dry run and a run with exit code 3 before any `CREATE`, and run once a `--map` is given | Mapping unit tests (no server); engine; the real program against the tests' own server | No real server with `.` as separator or with case-insensitive names. Not on Dovecot, whose names are case-sensitive |
| A25 TLS 1.0 only | Strict fails naming Legacy TLS after exactly one connection; after opting in the connection works, a backup completes, and its report records the profile, TLS 1.0 and the advice to change the password | Engine and real program against an in-process OpenSSL server | The in-process server has one empty folder: no mail was moved over TLS 1.0. A real old server product |
| A26 No encryption | Refused until Plaintext is chosen and acknowledged; then works, with the badge and the profile in the report. Backups of 1,023 messages succeeded on the Plaintext profile, with the profile and the password advice in the report. From the desktop: the plan shows the Plaintext warning first, and the report the profile and the advice | Real program against an in-process server and against Dovecot; desktop commands against an in-process server; the real window against Dovecot | |
| A27 Self-signed and expired certificates | Fails, details shown, pinned, works; a different certificate stops the connection and asks again | Engine (self-signed and expired); real program (self-signed); desktop commands and UI tests (self-signed, changed) | The "swap" points the account at a second server instead of changing one server's certificate. Not driven in the real window |
| A28 Flag sync | Passed against Dovecot 2.3.21: after flags changed at the source, a rerun updated the one message MailSave had added (flags read raw), left a message that was already there with the same UID, flags, date and bytes, and skipped and counted a message somebody had flagged at the destination. The source was unchanged (read raw) and its sessions sent only reading commands. Off with `--no-flag-sync`; off for `restore` unless `--sync-flags` | The real program against Dovecot and against the tests' own server; engine against in-memory accounts (also: a server that drops keywords, one that refuses flag changes, `\Deleted` at the source) | Other servers. A server with read-only folders (in-memory only) |
| A29 CLI alone (part) | Exit codes, JSON shape, no secret in arguments or output, for the account and folder commands, and for `backup`, `verify`, `jobs`, `report` and `archives` (0 completed, 1 with warnings, 2 failed, 3 paused or needs attention) | Real program | `restore` and `migrate` have the same evidence: 0 completed, 1 completed with a message refused, 2 a missing archive or unknown account, 3 a mapping to decide, an unknown outcome, a migration into its own source; one JSON object per command; canary passwords for both accounts in no output and no file. Whole of A29 on Windows and macOS |
| A30 Quirks corpus | 33 recorded cases handled as section 8.2 says. 28 of them are also met by a real backup or plan writing into a real archive, and none fails the job: a bad message fails alone and the next folder is still backed up. The other five are answers to `APPEND` and XOAUTH2 sign-in, which a backup never meets | IMAP adapter; backup engine with the scripted server | Real servers that misbehave in these ways |
| A31 Via archive and direct give the same result | Passed: the same mailbox migrated both ways gives identical destination contents and equal totals. In-memory accounts (12 messages through a 300-byte spool); the real program against the tests' own servers; the real program against Dovecot 2.3.21 with the 1,023-message corpus through a 256 KB spool, both destinations read by raw IMAP | Engine; real program; Dovecot | Windows and macOS; other server products; a large mailbox |
| A10 Kill the process (direct migration) | Passed: the real program killed with `SIGKILL` in a second round at four moments (after an object write, after an index commit, before an `APPEND`, after the server took one). Running the same command again left every message at the destination exactly once and no file in the spool | Real program against the tests' own servers, Linux | A real server (a kill cannot be timed there) |

M1's gate is "A01, A25 to A27, A13 subset, source audit". Each has evidence at the engine and command-line layers as listed, and the desktop now offers the same on Linux. The gate is not met in full until the tests have run on Windows and macOS.

M2's gate is "A02, A07, A23, A30". Each has evidence at the engine and command-line layers on Linux, against Dovecot where a real server matters. A25 and A26 say "backup succeeds" on a TLS 1.0 server and on a server without encryption. Both now have evidence: every Dovecot backup above ran on the Plaintext profile, and the real program completed a backup over TLS 1.0 after opting in to Legacy TLS, with the profile, the negotiated version and the password advice in its report (against the tests' own TLS 1.0 server, whose one folder is empty, so that run proves the journey and not volume). The gate is not met in full until the tests have run on Windows and macOS.

M3's gate is "A03, A04 (Dovecot), A05, A24, A29". A03, A04 and A05 passed through the real program against Dovecot 2.3.21, with both sides read by raw IMAP and the commands read from the server's logs. A24 passed at the mapping layer and through the real program against the tests' own server. A29 now covers restore and migrate. A24, A29 and the engine tests also passed in CI on Windows and macOS (CI run [50665855212](https://github.com/markcastle/mailsave/actions/runs/50665855212) on commit `2e56b0f`); A03, A04 and A05 need a real server and have run on Linux only, against one server product.

M4's gate is "A06, A08 to A12, A14, A15, A21, A22, A28". Each has evidence on Linux as its row says. A06, A11, A22 and A28 passed through the real program against Dovecot 2.3.21, with both accounts read by raw IMAP and the commands read from the server's logs. A08, A09 and A10 need a connection lost or a process killed at an exact moment; they passed through the real program against the tests' own IMAP server and with real `SIGKILL`s, not against Dovecot. A12 was already met in M3. A14, A15 and A21 for restores have evidence at the engine and use-case layers; the command line adds `jobs resume`. The tests that need no mail server also passed in CI on Windows and macOS (CI run [50704259594](https://github.com/markcastle/mailsave/actions/runs/50704259594) on commit `766a16d`); the Dovecot and kill tests have run on Linux only.

M5's gate is "A04 (Microsoft 365), A17 to A19, A31, usability walkthrough". A31 has evidence, and A17 is extended to direct migrations and to the desktop's restore and migration commands. A19 has evidence below the window for restore and migration; the real window and the walkthrough are not done. A04 for Microsoft 365 and A18 need a registered Microsoft app and a test mailbox.

## Check results

Run on 21 December 2026, Linux x64, at the end of M5's restore and migration screens (debug builds with `CARGO_PROFILE_DEV_DEBUG=0`):

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed (also with `-p mailsave-cli --features test-hooks`) |
| `cargo test --workspace` | 993 passed, 0 failed, 21 ignored (they need a real server, a real keyring, or five minutes) |
| `cli_restore` with the main thread's stack limited (`ulimit -s 1024`, `512`, `256`) | 16 passed each time. Before the stack fix, 3 failed at 1024 and all 16 below 704 |
| The Dovecot tests with `--ignored` (`imap_dovecot`, `cli_dovecot`, `backup_dovecot`, `cli_backup_dovecot`, `cli_restore_dovecot`) | 8, 2, 2, 1 and 5 passed, against Dovecot 2.3.21. The 100,000-message memory test passed too. The two operating-system keyring tests failed: this container has no keyring |
| The kill tests (`--features test-hooks --test cli_backup_crash --test cli_restore_crash`) | 4 and 5 passed |
| `cargo llvm-cov --workspace --exclude mailsave-app --fail-under-lines 90 --summary-only` | Passed: 95.55% of lines (without the Dovecot and kill tests) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p mailsave-core -p mailsave-cli --no-deps` | Passed |
| `cargo xtask licences --check` | Passed (no dependency changed) |
| `npm run lint`, `npm run ui:build`, `npm run ui:unit` | Passed; 208 UI tests in 22 files (36 new) |
| The generated TypeScript types | Regenerated: the restore and migration types were added |
| `npx tauri build`, the real window | Not run this time |

### At the end of M5's direct mode

Run on 21 December 2026, Linux x64 (debug builds with `CARGO_PROFILE_DEV_DEBUG=0`):

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed (also with `-p mailsave-cli --features test-hooks`) |
| `cargo test --workspace` | 989 passed, 0 failed, 21 ignored (they need a real server, a real keyring, or five minutes) |
| The Dovecot tests with `--ignored` (`imap_dovecot`, `cli_dovecot`, `backup_dovecot`, `cli_backup_dovecot`, `cli_restore_dovecot`) | 8, 2, 2, 1 and 5 passed, against Dovecot 2.3.21 |
| The kill tests (`--features test-hooks --test cli_backup_crash --test cli_restore_crash`) | 4 and 5 passed |
| `cargo llvm-cov --workspace --exclude mailsave-app --fail-under-lines 90 --summary-only` | Passed: 95.55% of lines (without the Dovecot and kill tests). `restore/direct.rs` 95%, `archive/spool.rs` 95%, the CLI's `direct.rs` 91% |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p mailsave-core -p mailsave-cli --no-deps` | Passed |
| `cargo xtask licences --check` | Passed (no dependency changed) |
| `npm run lint`, `npm run ui:build`, `npm run ui:unit` | Passed; 172 UI tests (none new: direct mode has no screen) |
| The generated TypeScript types | Regenerated, no change |
| `npx tauri build`, the real window, the 100,000-message test | Not run this time |

One test was corrected on the way: the A05 Dovecot test let the server stamp arrival times, and failed on `main` after M4 was merged (run [50708106294](https://github.com/markcastle/mailsave/actions/runs/50708106294)) when two copies fell either side of a second. It now sets the dates itself.

### At the end of M4

Run on 21 December 2026, Linux x64, at the end of M4's engine and command-line work (debug builds with `CARGO_PROFILE_DEV_DEBUG=0`):

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed (also with `-p mailsave-cli --features test-hooks`) |
| `cargo test --workspace` | 968 passed, 0 failed, 20 ignored (they need a real server, a real keyring, or five minutes) |
| The Dovecot tests with `--ignored` (`imap_dovecot`, `cli_dovecot`, `backup_dovecot`, `cli_backup_dovecot`, `cli_restore_dovecot`) | 8, 2, 2, 1 and 4 passed, against Dovecot 2.3.21 |
| The kill tests (`--features test-hooks --test cli_backup_crash --test cli_restore_crash`) | 4 and 4 passed |
| `cargo llvm-cov --workspace --exclude mailsave-app --fail-under-lines 90 --summary-only` | Passed: 95.62% of lines (without the Dovecot and kill tests) |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p mailsave-core -p mailsave-cli --no-deps` | Passed |
| `cargo xtask licences --check` | Passed (no dependency changed) |
| `npm ci`, `npm run lint`, `npm run ui:build`, `npm run ui:unit` | Passed; 172 UI tests (none new: M4 has no screens) |
| The generated TypeScript types | Regenerated, no change |
| `npx tauri build`, the real window, the 100,000-message test | Not run this time |

Files under 90% line coverage now: `mailsave-core/src/restore/engine.rs` (81%, as before: a destination folder replaced in the middle of a run, a message that comes back as neither exact nor equivalent, failures of MailSave's own database between two steps, and now the flag sync paths for a folder replaced or a connection lost during a flag change), `restore/migration.rs` (84%), `restore/planner.rs` and `restore/service.rs` (89%), `imap/destination.rs` (86%), `mailsave-cli/src/restore.rs` (87%), and from before `mailsave-cli/src/backup.rs`, `show.rs`, `accounts.rs`, `terminal.rs`, `mailsave-core/src/backup/engine.rs` and `mailsave-update/src/install.rs`.

On GitHub, CI run [50704259594](https://github.com/markcastle/mailsave/actions/runs/50704259594) on commit `766a16d` passed every job: lint, `cargo test --workspace` on `ubuntu-22.04`, `windows-latest` and `macos-latest`, coverage, the `mail-server` job (which now includes the restore kill tests and the rerun and flag sync test against Dovecot), the screens job, the release tooling tests and the dependency audit. The installer jobs do not run on pull requests and were skipped.

### At the end of M3

Run on 20 December 2026, Linux x64, at the end of M3 (debug builds with `CARGO_PROFILE_DEV_DEBUG=0`):

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed |
| `cargo test --workspace` | 940 passed, 0 failed, 19 ignored (they need a real server, a real keyring, or five minutes). One earlier run of this command had one failure in `account_tests::when_the_system_store_cannot_keep_the_password...`, a test M3 did not touch; it passed on every later run and alone, so it is recorded here as a suspected timing flake, not explained |
| The Dovecot tests with `--ignored` (`imap_dovecot`, `cli_dovecot`, `backup_dovecot`, `cli_backup_dovecot`, `cli_restore_dovecot`) | 8, 2, 2, 1 and 3 passed, against Dovecot 2.3.21 |
| The kill tests (`--features test-hooks --test cli_backup_crash`) | 4 passed |
| `cargo llvm-cov --workspace --exclude mailsave-app --fail-under-lines 90 --summary-only` | Passed: 95.86% of lines |
| `RUSTDOCFLAGS="-D warnings" cargo doc -p mailsave-core -p mailsave-cli --no-deps` | Passed |
| `cargo xtask licences --check` | Passed, after regenerating for `mail-parser`, `unicode-normalization` and `chrono` |
| `npm ci`, `npm run lint`, `npm run ui:build`, `npm run ui:unit` | Passed; 172 UI tests (none new: M3 has no screens) |
| `npx tauri build`, the real window, the 100,000-message test | Not run this time |

Files under 90% line coverage now: `mailsave-core/src/restore/engine.rs` (81%: what is left is mostly the paths for a destination folder replaced in the middle of a run, a message that comes back as neither exact nor equivalent, and failures of MailSave's own database between two steps), `restore/migration.rs` (84%), `restore/planner.rs` and `restore/service.rs` (89%), `imap/destination.rs` (87%), `mailsave-cli/src/restore.rs` (86%), and from before M3 `mailsave-cli/src/backup.rs`, `show.rs`, `accounts.rs`, `terminal.rs`, `mailsave-core/src/backup/engine.rs` and `mailsave-update/src/install.rs`.

On GitHub, CI run [50665855212](https://github.com/markcastle/mailsave/actions/runs/50665855212) on commit `2e56b0f` passed every job: lint, `cargo test --workspace` on `ubuntu-22.04`, `windows-latest` and `macos-latest`, coverage, the `mail-server` job (which now includes the restore and migration tests against Dovecot), the screens job, the release tooling tests and the dependency audit. The installer jobs do not run on pull requests and were skipped.

### At the end of M2's desktop work

Run on 20 December 2026, Linux x64, at the end of M2's desktop work (debug builds with `CARGO_PROFILE_DEV_DEBUG=0`, because the machine was short of disk):

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed |
| `cargo test --workspace` | 857 passed, 0 failed, 16 ignored (they need a real server, a real keyring, or five minutes) |
| `cargo xtask licences --check` | Passed, after adding `tauri-plugin-dialog`, `tauri-plugin-fs` and `rfd` |
| `npm run lint`, `npm run ui:build` | Passed |
| `npm run ui:unit` with coverage | 172 passed; 98.92% of lines, 95.54% of branches (109 tests and about 98% before) |
| `npx tauri build --debug --no-bundle` | Passed |
| The real window under Xvfb against Dovecot 2.3.21 | Ran by hand, as described in "M2 in detail" |
| The Dovecot tests with `--ignored`, the kill tests, the 100,000-message test, `cargo llvm-cov` | Not run this time: the engine and the command line did not change apart from `backup_planned` and the TypeScript derives, and the disk was too full for a coverage build. Their last results are in the list below |

Results of 20 December 2026 at the end of M2's engine and command-line work, kept for reference: the Dovecot tests (`imap_dovecot`, `cli_dovecot`, `backup_dovecot`, `cli_backup_dovecot`) 8, 2, 2 and 1 passed; the kill tests 4 passed; the 100,000-message test 1 passed; `cargo llvm-cov --workspace --exclude mailsave-app --fail-under-lines 90` passed at 96.95% of lines; `RUSTDOCFLAGS="-D warnings" cargo doc -p mailsave-core -p mailsave-cli --no-deps` passed.

Files under 90% line coverage then: `mailsave-cli/src/backup.rs` (82%: the Ctrl-C paths run in a child process that is then interrupted, so their coverage is not recorded), `mailsave-cli/src/show.rs` (88%), `mailsave-core/src/backup/engine.rs` (89%: the remaining lines are archive failures in the middle of a run that the tests cannot yet provoke), and three from before M2 (`mailsave-cli/src/accounts.rs`, `mailsave-cli/src/terminal.rs`, `mailsave-update/src/install.rs`).

The new CI steps (the Dovecot backup tests and the kill tests in the `mail-server` job) have not run on GitHub yet.

## Platforms

| Platform | Built | Run |
|---|---|---|
| Linux x64 | Yes (debug, unbundled) | Yes |
| Windows x64 | No | No |
| macOS | No | No |
