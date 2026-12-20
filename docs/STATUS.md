# Status

What is really built and tested, as of 20 December 2026. The [specification](SPECIFICATION.md) says what MailSave will do; this page says what it does today. If the two disagree, this page is the honest one.

**In one line:** MailSave can save an account, test its connection and count its folders, and back an account up into an archive, incrementally, from the desktop app and from the command line. All of that only reads from the mail server. It cannot restore or migrate anything yet.

## Milestones

| Milestone | State | Notes |
|---|---|---|
| M0 Foundation and spikes | Mostly done | Open items below |
| M1 Accounts and inventory | Engine, command line and desktop done. Automated tests pass on Linux, Windows and macOS; the real window has run on Linux only | See "M1 in detail" below. The window itself and the operating system's credential store are still unproven on Windows and macOS |
| M2 Backup | Engine, command line and desktop done. Automated tests pass on Linux, Windows and macOS; the real window, Dovecot and the kill tests have run on Linux only | See "M2 in detail" below. The gate (A02, A07, A23, A30) has evidence on all three systems from the tests that use their own server, and against Dovecot on Linux only |
| M3 Restore and migration via archive | Not started | |
| M4 Resilience and reruns | Not started | |
| M5 Direct mode, full UI, OAuth | Not started | |
| M6 Release candidate | Not started | |

## What exists

| Part | State | Evidence (on Linux x64 unless it says otherwise; "CI on three systems" below says what also ran on Windows and macOS) |
|---|---|---|
| `mailsave-core`: typed IDs, errors, clock, security profiles, account model | Built | Unit tests |
| `mailsave-core::persistence`, `credentials`, `accounts`: application database, credential stores, account service | Built | Unit and integration tests on a real SQLite file. The operating system's credential store ran against a headless GNOME Keyring on Linux only |
| `mailsave-core::tls`: Strict and Pinned on rustls, Legacy TLS on vendored OpenSSL 3.5, required STARTTLS | Built | In-process servers for TLS 1.0 to 1.3, old ciphers and every certificate problem. Linux. The first CI run failed some of these on macOS because of its 825-day rule; the tests and the certificate inspection were changed for it. They pass on macOS and Windows in CI now (20 December 2026) |
| `mailsave-core::imap`: read-only IMAP adapter | Built | Scripted fake server, a 33-case quirks corpus, and a local Dovecot 2.3.21 |
| `mailsave-core::connection`: the phase pipeline and the use cases (connection test, folder list, inventory, certificate inspection, Legacy TLS diagnostic) | Built | 37 tests with a fake network, the scripted server and the in-process TLS servers |
| `mailsave-core::archive`: the `mailarc` v1 format, durable writes, journal, rebuild, verify, export, writer lock | Built | 179 tests, including crash-boundary and hostile-archive tests |
| `mailsave-update`: release lookup, checksum and signature check, self-replace | Built | 23 tests. Never run against a real release |
| `mailsave-core::backup`: plan (dry run), the copying engine, retries and reconnects, pause and cancel, verification, reports, the job use case | Built | 31 engine tests and 13 use-case tests against an in-memory account with a real archive; 18 tests that put the quirks corpus through the engine; the A02 corpus (1,023 messages) and a fault-injecting proxy against a local Dovecot 2.3.21 |
| `mailsave-core::jobs` and the job tables (application database version 3) | Built | State machine, queue, requests from another program, interrupted-on-startup: unit tests and tests on a real database file |
| `mailsave` CLI: `accounts add, list, test, edit, remove, pin, diagnose`, `folders [--inventory]`, `update`, `--json`, exit codes | Built | The real program run against in-process servers and a local Dovecot; see [command-line.md](command-line.md) |
| Desktop backup: the Backup flow, Jobs and Archives screens, and the backup, job and archive commands | Built | 3 command tests against an IMAP server inside the test (with a canary password, a slow server for pause, resume, waiting and cancel, and an archive damaged on purpose) and 13 new unit tests in the shell (56 in all); 172 UI tests (63 new) on fixtures written from those command tests; the real window driven under Xvfb against a local Dovecot 2.3.21, including a kill and a resume (below) |
| `mailsave` CLI: `backup [--dry-run]`, `verify [--rebuild-index]`, `jobs list, show, pause, resume, cancel`, `report [--format json or csv]`, `archives list, show` | Built | The real program against a small IMAP server inside the tests (every platform CI runs), against the local Dovecot, and killed with SIGKILL mid-backup |
| `xtask`: changelog, version, release, licences, `latest.json` | Built | 42 tests. A release cut was rehearsed in a throwaway copy |
| Desktop shell: Tauri window, navigation, settings, themes, update policy | Built | Ran as a real window under Xvfb |
| Desktop accounts: Accounts screen, the account and folder commands, one data folder with the command line | Built | 44 Rust unit tests and 3 command tests against in-process servers (with a canary password); 109 UI tests on fixtures written from real engine output; the real window driven under Xvfb against a local Dovecot (below) |
| CI, release and rollback workflows, install scripts | CI runs on every push; release and rollback written | Release and rollback have **never run**. CI passed in full on the M2 pull request on 20 December 2026, the `mail-server` job (Dovecot, kill and keyring tests) included; see "CI on three systems" |
| IMAP client library choice | Decided | [ADR 0001](adr/0001-imap-client-library.md), from experiments against Dovecot 2.3.21 |
| TLS backends and security profiles | Decided | [ADR 0002](adr/0002-tls-backends-and-security-profiles.md), from about 50 connection cases on Linux |

Whole workspace on Linux, 20 December 2026: `cargo fmt`, `cargo clippy -D warnings` and all tests pass. `cargo test --workspace` also passes on Windows and macOS in CI. The numbers are in "Check results" at the end.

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
- [ ] **Windows and macOS.** `cargo test --workspace` passes on both in CI (20 December 2026; "CI on three systems" below), which covers the engine, the command-line tests and the desktop's command tests and unit tests, the engine thread per command among them. Still unproven there: the real window, WebView2 and WKWebView rendering, and the operating system's credential store (its tests are `#[ignore]`d and CI runs them on Linux only).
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

Checks run on 20 December 2026, on Linux x64 by hand and on Linux, Windows and macOS in CI: see "Check results" at the end of this page.

Open in M2:

- [x] **The desktop backup screens.** What ran in the real window, on Linux, under Xvfb, against a local Dovecot 2.3.21 with 4,083 synthetic messages in 10 folders (a Plaintext account, password kept for the session only because the test machine has no Secret Service): the plan, with the Plaintext warning first; a backup started from that plan, paused part way and resumed to completion, verified at V4 for what each run stored; the report; a second backup into another archive killed with `SIGKILL` part way, shown after a restart as interrupted on the Dashboard and in Jobs, resumed (it first stopped as "needs attention" because the session-only password was gone, then completed once the password was entered in the connection test, with the 832 messages of the killed run counted as already there); and Verify, clean, then with one message file changed and another removed. The synthetic password was then searched for in the data folder, both archives, the app's standard output and its `MailSave.log`: it is in none of them. Screenshots: `docs/images/m2-*.png` (taken just before two cosmetic fixes: a notice about a pause that had already happened stayed on screen, and the Choose folder button sat lower than its field).
- [ ] **The system folder picker opened in the real window but could not choose a folder under Xvfb**: with no desktop session the GTK dialog stayed on "Recent" and its Open button stayed disabled. The path was typed into the field instead, which the window also offers. The export dialog (`export_report`) was not opened in the real window; the export itself is tested below the window (JSON, CSV, never over an existing file).
- [ ] **Closing the window during a backup does not ask first (J-3).** The process ends, the job is shown as interrupted at the next start and can be resumed; the archive stays consistent (seen in the real window with `SIGKILL`). The question "keep running or pause and quit" is not built.
- [ ] **No `job_warning` event.** Warnings are in the plan and the report. Nothing a backup does produces a warning that cannot wait for the report.
- [ ] **Verify cannot be stopped** once started, and has no queue: it reads the archive while a backup may be writing to it, which the archive allows (readers do not block the writer).
- [ ] **The desktop and the command line running backups at the same moment** has not been tried. Both take the same application lock, and two command-line programs were tested queueing behind each other; the desktop's own queueing (a second job waits and says so, and can be cancelled while it waits) is tested at the command layer.
- [ ] **A job's report after a kill shows "found 0"** for the folder that was being read, because the archive's scan of that folder never ended. The stored count is right. This is the engine's report-from-the-archive (ADR 0005), shown as it is.
- [ ] **Windows and macOS.** `cargo test --workspace` passes on both in CI (20 December 2026, commit `b59e642`): the engine, the `mailsave` program against the tests' own server, and the desktop's backup commands. The real window, a real mail server product and a killed process have not run there. What is proven and what is not is listed below.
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

What CI proved on Windows and macOS for M2 (20 December 2026, commit `b59e642`, [the pull request's run](https://github.com/markcastle/mailsave/actions/runs/50564720321); the counts are in "Check results"):

- The whole of `cargo test --workspace` passes on Windows Server 2025 (x64) and macOS 26 (arm64). The tests use a TCP server inside the test process and temporary directories. The Dovecot and keyring tests are `#[ignore]`d there, as on any machine without them.
- The gate tests that need no real server product: A02 and A07 through the real `mailsave` program against the tests' own server (a first backup compared byte for byte, a connection cut in the middle of a message) and through the engine; A23 (`mailsave verify` on a damaged and a missing message); A30 (the quirks corpus through the adapter and the backup engine).
- `fs4::available_space` and `std::path::absolute`: every plan asks for the free space of a temporary directory, and every job stores its archive's absolute path, so both ran with Windows drive-letter paths. Nothing checks the number the system returns, and UNC paths were not tried.
- The application lock with a second `mailsave` waiting in the queue (`LockFileEx` on Windows): `a_second_backup_started_while_one_runs_waits_its_turn` (two real processes) and the engine's queue tests pass on both.
- A pause asked from a second `mailsave` process, and the resume after it, pass on both.
- The desktop's backup commands (`backup_commands`, three tests, below the window) and the shell's unit tests pass on both, the job thread per backup included. On Windows and macOS the scenario runs with all its checks; the byte-for-byte comparison with the UI fixture file is made on Linux only, because folder paths differ.

What still needs proving on Windows and macOS for M2:

- Ctrl-C: the pause on the first press and the hard stop on the second are tested by sending `SIGINT`, on unix only. That test passes on macOS. Windows console control events go through the same `tokio::signal::ctrl_c`, untested.
- The kill tests (A10) use `SIGKILL`, are unix only and need the test-hooks build; CI runs them on Linux only. Not run on macOS. `TerminateProcess` on Windows has not been tried.
- The memory tests read `/proc` and are Linux only.
- Sixteen more tests are unix only (owner-only permissions, symbolic links, `SIGINT`) and do not exist on Windows. What the archive does about links and permissions on Windows is untested.
- `std::path::absolute` with UNC paths.
- Live progress on one line uses a carriage return and an ANSI "erase line" on standard error; untested in the Windows console.
- The desktop backup in a real window: the system folder and save dialogs (`rfd`: the Windows and macOS dialogs are different code), WebView2 and WKWebView rendering of the new screens, and a window killed mid-backup.
- A real mail server product. Dovecot runs in CI on Linux only.
- An installer of this commit. The installer jobs do not run on pull requests. They built all three installers at an earlier commit of this branch (`10fe3c4`, before the desktop backup was merged in); nobody has installed or opened one.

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
| Section 11's job tables include `archive_locations`, `job_items`, `attempts`, `transfer_mappings`, `job_events` | Only `jobs` and `job_folders` exist ([ADR 0005](adr/0005-backup-jobs-and-test-hooks.md)). The rest belong to restore and migration |
| AF-10 says a missing or damaged object "makes verification fail for that message". It does not say whether a later backup may fetch it again | It may not: nothing is repaired silently. Verify reports it; the person decides |
| Section 12 names the commands `plan_transfer`, `get_plan` and `start_job`, and has the window start a job from a plan without saying where the plan lives | `plan_backup` and `start_backup`. The plan stays in Rust under its ID; the window sends only the ID, so it cannot hand in a plan of its own. A plan is used once and refused after 30 minutes (the engine's own limit stays 24 hours); `get_job` returns the plan of a job. Recorded in section 12 as M2 additions |
| Section 12: `export_report` writes "to a chosen folder; never overwrites" | The system save dialog, opened from Rust, chooses a file; a file that exists is refused (`fileExists`) and left as it was. The window never names a path to write |
| Section 12: "only these commands and the native file picker" | Stricter: the window has no dialog permission at all. `choose_folder` opens the picker from Rust and returns the path; every path the window sends back is checked again (absolute, a real folder, a plain archive name, an existing archive has a manifest) |
| RL-8 asks for about four progress events a second per job | The engine already coalesces (`Coalescer`); the shell forwards each snapshot as `job_progress`. Verification progress is coalesced in the shell the same way |
| J-3 asks the window to ask on close whether to keep running | Not built (see above) |
| Section 6.2 lists `mailsave report <job> --format json|csv` but not what `--json` (the global flag) does with it | Without `--format`: text. With `--format`: the report itself. With `--json` as well: the usual object, carrying `report` or `csv` |

## Open items for M0

- [x] Create the GitHub repository and push. CI runs on every push. Release and rollback are still unproven.
- [ ] Generate the updater signing key and put the public half in `src-tauri/tauri.conf.json` and `crates/mailsave-update/src/signature.rs` (steps in [developing.md](developing.md)). Until then nothing can be released and `mailsave update` refuses to install.
- [ ] First pre-release, then a second one that the first finds and installs (acceptance test A32).
- [x] Run the test suite on Windows and macOS. macOS passed on the first CI run (19 Dec 2026). Windows found a real bug in the journal writer, now fixed. `cargo test --workspace` has since passed on both, with everything of M1 and M2 in it (20 December 2026, commit `b59e642`). The tests that are unix only or `#[ignore]`d there are listed under "CI on three systems".
- [ ] Prove the vendored OpenSSL build on Windows (static C runtime) and macOS (universal). The CI job is in `spikes/legacy-tls/ci/`.
- [ ] Spike 3, rewrite behaviour against Microsoft 365: needs a test mailbox and an Entra app registration.
- [x] Spike 4, keyring backends: [ADR 0003](adr/0003-credential-storage.md). Linux measured; Windows and macOS still to be run in CI.
- [ ] Add `cargo deny` beside `cargo audit` (spec SE-9).
- [x] Generate the TypeScript types from Rust instead of writing them by hand (spec section 12). `ts-rs` writes `ui/src/api/generated.ts`; a test fails when it is stale. The settings, update and About types moved too.
- [x] Pick one `rustls` crypto provider for the workspace: `ring`, chosen explicitly. rustls has since deprecated it; see the decisions below.

## Decisions waiting for the owner

- **Is M2's gate met on Windows and macOS?** A02, A07, A23 and A30 pass there in CI through the engine and the real program, against the tests' own server. Against Dovecot they have run on Linux only, and the real window has not been opened on Windows or macOS. *Recommendation:* count the gate as met for the engine and the command line, and keep "the real window on Windows and macOS" as an open item for M6's release candidate.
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

None of A01 to A34 has been run in full on all three platforms, and none that involves restore or migration has been run at all. What has evidence today is below. The evidence is from Linux x64. The parts that are ordinary tests (the engine, the real program against the tests' own servers, the desktop commands) also pass on Windows and macOS in CI; everything against Dovecot, the kill tests, the memory measurements and the real window are Linux only.

| Test | Evidence | Layer | Not covered |
|---|---|---|---|
| A01 Two accounts on one server | Passed against Dovecot 2.3.21 | IMAP adapter, and the real `mailsave` program | Desktop with two accounts on one server: not run |
| A02 Back up 1,000+ synthetic messages | Passed against Dovecot 2.3.21: 1,023 messages in 12 folders (nested, empty, Unicode names), repeated Message-IDs, identical bytes in one folder and across folders, attachments, flags and keywords, bare LF, NUL, 8-bit headers, no final newline, a 5,000-character line, messages of 1 to 5 MiB. Every occurrence, exact bytes (SHA-256 and byte for byte, read from the `.eml` files), flags, internal dates, folder names and multiplicity match what a raw IMAP fetch returns. Dovecot itself rewrites two of them on delivery (bare LF, NUL); for those the expected bytes are what the server returns | Engine and real program against Dovecot. Also the engine against an in-memory account, and the real program against the tests' own server; those two also on Windows and macOS in CI | Any other server product. Dovecot on Windows and macOS |
| A07 Drop the network mid-FETCH | Passed: a proxy in front of Dovecot cut one connection in the middle of a message, stalled the next and ended the third early. All 30 messages were stored with the right bytes, and every message's `\Seen` on the server was as before | Engine against Dovecot through a fault-injecting proxy; the real program against the tests' own server cutting a connection mid-message; engine against an in-memory account | A real flaky network. The Dovecot proxy run on Windows and macOS (the other two layers pass there in CI) |
| A10 Kill the process (backup part) | Passed: the real program killed with `SIGKILL` after an object write, after an index commit, in the middle of a folder, and twice in a row. Each time the archive opened and verified, the job showed as interrupted with a report built from the archive, and the next run or a resume completed it with every message stored exactly once. The desktop app killed with `SIGKILL` mid-backup: interrupted after the restart, resumed, every message once | Real program, unix; the real window once, by hand | "After intent, after server OK": there is no `APPEND` yet. Windows |
| A13 Clear errors (subset) | Invalid certificate: passed. Locked or missing keyring: passed, the account falls back to asking each time and says why | Engine with fake and in-process servers; real program for certificates; headless GNOME Keyring for the store | Quota, oversize, permission, expired OAuth, disk full |
| A15 Queue and one runner (part) | A second `mailsave backup` started while one runs waits and then runs; two jobs started together in one program run one after the other in start order; a job cannot be resumed while another program runs jobs. In the desktop commands a second backup waits, says so (`waitingBehind`), refuses Pause while it waits and can be cancelled | Real program (two processes), engine, desktop commands | Desktop and command line together. Connection limits |
| A19 Wizard, progress, pause and resume, report export (part) | The backup flow, live progress, pause, resume and the report ran in the real window; export ran at the command layer | Real window on Linux, once, by hand; desktop commands; UI tests | Export from the real window, archive reopen, Windows and macOS |
| A16 Hostile archives (part) | Passed | Archive tests | The rest of A16 |
| A17 Canary secrets (part) | A canary password is in no output, error, report or data-folder file, and in no tracing event; in no response, error or event of any desktop command, the backup commands and their events included. After a backup it is also in no file of the application database folder (job records, plans, reports) and in no file of the archive. After the real-window run, the synthetic password was in no file of the data folder, the archives, the app's standard output or its `MailSave.log` | Engine, real program, desktop commands (below the window), the real window once | Other platforms' log folders |
| A20 Memory bounds (part) | Passed: planning a 100,000-message folder costs 1.2 MiB more than a 1,000-message one; six 16 MiB messages cost twice one message on top of the baseline; a full 100,000-message backup peaked at 54.6 MiB (run by hand) | Real program, peak resident memory from the kernel, Linux | "UI stays responsive": no desktop backup yet. Windows and macOS |
| A21 Source changes during a job (backup part) | Passed: mail added, flagged and deleted on Dovecot between runs: only the two new messages were fetched, one flag update recorded, the deleted message kept and marked as gone. Arrivals, deletions and a renumbered folder between plan and run, and a folder renumbered during a run: each handled as section 9.6 says and reported | Engine against Dovecot (between runs); engine against an in-memory account (during a run) | Renames. Changes during a run on a real server |
| A22 Command audit (part) | Sessions sent only `CAPABILITY`, `LOGIN`, `AUTHENTICATE`, `NAMESPACE`, `LIST`, `EXAMINE`, `UID FETCH`, `NOOP`, `LOGOUT`. For backups this is checked three ways: the client's own audit in every report, the command list of the tests' server, and Dovecot's own session logs, read by the tests for exactly the sessions MailSave opened. Only `BODY.PEEK[]` is ever asked for | Engine, real program, Dovecot | Destination rules, which have no code yet |
| A23 Corrupt and missing objects (part) | Passed: one stored message altered and another removed; `mailsave verify` names each, as CORRUPT and MISSING with its path, counts the archived messages affected, changes nothing and exits with code 2. The desktop's Verify lists them under Damaged and Missing and says MailSave repairs nothing, in the command tests and in the real window | Archive tests; real program; desktop commands; the real window | Restore |
| A25 TLS 1.0 only | Strict fails naming Legacy TLS after exactly one connection; after opting in the connection works, a backup completes, and its report records the profile, TLS 1.0 and the advice to change the password | Engine and real program against an in-process OpenSSL server | The in-process server has one empty folder: no mail was moved over TLS 1.0. A real old server product |
| A26 No encryption | Refused until Plaintext is chosen and acknowledged; then works, with the badge and the profile in the report. Backups of 1,023 messages succeeded on the Plaintext profile, with the profile and the password advice in the report. From the desktop: the plan shows the Plaintext warning first, and the report the profile and the advice | Real program against an in-process server and against Dovecot; desktop commands against an in-process server; the real window against Dovecot | |
| A27 Self-signed and expired certificates | Fails, details shown, pinned, works; a different certificate stops the connection and asks again | Engine (self-signed and expired); real program (self-signed); desktop commands and UI tests (self-signed, changed) | The "swap" points the account at a second server instead of changing one server's certificate. Not driven in the real window |
| A29 CLI alone (part) | Exit codes, JSON shape, no secret in arguments or output, for the account and folder commands, and for `backup`, `verify`, `jobs`, `report` and `archives` (0 completed, 1 with warnings, 2 failed, 3 paused or needs attention) | Real program | Restore, migrate |
| A30 Quirks corpus | 33 recorded cases handled as section 8.2 says. 28 of them are also met by a real backup or plan writing into a real archive, and none fails the job: a bad message fails alone and the next folder is still backed up. The other five are answers to `APPEND` and XOAUTH2 sign-in, which a backup never meets | IMAP adapter; backup engine with the scripted server | Real servers that misbehave in these ways |

M1's gate is "A01, A25 to A27, A13 subset, source audit". Each has evidence at the engine and command-line layers as listed, and the desktop now offers the same on Linux. The tests have now run on Windows and macOS in CI, except A01 and the credential store part of A13, which need Dovecot and a real keyring and ran on Linux only. The real window has not been opened on either.

M2's gate is "A02, A07, A23, A30". Each has evidence at the engine and command-line layers on Linux, against Dovecot where a real server matters. A25 and A26 say "backup succeeds" on a TLS 1.0 server and on a server without encryption. Both now have evidence: every Dovecot backup above ran on the Plaintext profile, and the real program completed a backup over TLS 1.0 after opting in to Legacy TLS, with the profile, the negotiated version and the password advice in its report (against the tests' own TLS 1.0 server, whose one folder is empty, so that run proves the journey and not volume). The tests have now run on Windows and macOS in CI at the same layers, with the tests' own server in place of Dovecot; the Dovecot runs are Linux only. Whether that meets the gate, or whether a real server product on each system is wanted first, is in "Decisions waiting for the owner".

## Check results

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

### CI on three systems

GitHub Actions, 20 December 2026, commit `b59e642`, [the M2 pull request's run](https://github.com/markcastle/mailsave/actions/runs/50564720321). Every job passed. The numbers are read from the job logs.

| Job | Result |
|---|---|
| `test` on Ubuntu 22.04 (x64): `cargo test --workspace --locked` | 858 passed, 0 failed, 16 ignored |
| `test` on macOS 26 (arm64): the same command | 856 passed, 0 failed, 15 ignored |
| `test` on Windows Server 2025 (x64): the same command | 840 passed, 0 failed, 15 ignored |
| `mail-server` on Ubuntu 22.04: the `#[ignore]`d tests against Dovecot and a headless keyring, and the kill tests | Dovecot 8, 2, 2 and 1 passed (`imap_dovecot`, `cli_dovecot`, `backup_dovecot`, `cli_backup_dovecot`); kill tests 4 passed; keyring 2 passed |
| `lint`, `release tooling tests`, `screens`, `dependency audit`, `coverage` (all on Ubuntu) | Passed |
| `installer` (three systems) | Did not run: it is skipped on pull requests |

Why the numbers differ. macOS lacks the two memory tests, which read `/proc`. Windows lacks those two and 16 more that are unix only: owner-only permissions, symbolic links in an archive, and the two Ctrl-C tests. The 15 tests ignored on Windows and macOS are the 13 Dovecot tests and the 2 keyring tests; Linux also ignores the 100,000-message backup.

What this run does not show: a real window, a real credential store or a real mail server product on Windows or macOS, and any installer. A run of the same commit started by hand, which would have built the installers, did not start: GitHub refused its jobs for a billing reason. So did the run on `main` later that day.

## Platforms

| Platform | Built | Tests | The app itself |
|---|---|---|---|
| Linux x64 | Yes (debug, unbundled) | Pass, by hand and in CI | Ran as a real window under Xvfb, and from the command line |
| Windows x64 | Test build in CI. An installer built in CI at an earlier commit (`10fe3c4`), not at this one | Pass in CI | Never opened; no installer was ever installed |
| macOS (arm64 in CI) | Test build in CI. A universal installer built in CI at an earlier commit (`10fe3c4`), not at this one | Pass in CI | Never opened; no installer was ever installed |
