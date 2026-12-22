// Generated from the Rust DTOs by src-tauri/src/generated_types.rs. Do not edit.
// Regenerate with: MAILSAVE_WRITE_TYPES=1 cargo test -p mailsave-app --lib generated_types

/**
 * Light, dark, or whatever the operating system is using.
 */
export type Theme = "light" | "dark" | "system";

/**
 * Everything the person can set today. More arrives with later milestones
 * (default archive folder, connections per server, timeouts, logging).
 *
 * As JSON, missing keys take their defaults, so an older settings file
 * always loads.
 */
export type Settings = { 
/**
 * Colour scheme of the window.
 */
theme: Theme, 
/**
 * Whether MailSave asks GitHub Releases for a newer version at all
 * (UP-4, SE-8). On by default.
 */
checkForUpdates: boolean, 
/**
 * Whether a newer version is installed without asking once no job is
 * running. Off by default.
 */
autoUpdate: boolean, };

/**
 * A change the window asks for. Every field is optional; only the ones
 * present are changed. Unknown fields are refused, so a typo in the window
 * is an error rather than a silently ignored setting.
 */
export type SettingsChange = { 
/**
 * New theme, if changing.
 */
theme?: Theme, 
/**
 * New value for "Check for updates", if changing.
 */
checkForUpdates?: boolean, 
/**
 * New value for "Install updates automatically", if changing.
 */
autoUpdate?: boolean, };

/**
 * What went wrong, as a stable machine-readable code.
 *
 * The serialised strings are part of the command contract: add codes
 * freely, but never rename or reuse one.
 */
export type ErrorCode = "settingsUnreadable" | "settingsNotSaved" | "updatesTurnedOff" | "updateCheckFailed" | "alreadyUpToDate" | "updateInstallFailed" | "updateNeedsPackageManager" | "notAnInstalledRelease" | "jobDidNotPause" | "invalidRequest" | "browserNotOpened" | "databaseFailed" | "accountNotFound" | "invalidAccount" | "acknowledgementRequired" | "credentialStoreUnavailable" | "credentialStoreFailed" | "accountInUse" | "certificateChanged" | "jobNotFound" | "jobStateConflict" | "planExpired" | "archiveFailed" | "reportUnavailable" | "exportFailed" | "fileExists" | "unexpected";

/**
 * An error as the window receives it, in camelCase JSON.
 *
 * Build one with [`AppError::new`]; `retryable` and `suggested_action` come
 * from the code so they can never disagree with it.
 */
export type AppError = { 
/**
 * Stable code to switch on.
 */
code: ErrorCode, 
/**
 * What happened, in plain words, for the person.
 */
message: string, 
/**
 * Whether trying again later could help.
 */
retryable: boolean, 
/**
 * The next step to offer, if any.
 */
suggestedAction: string | null, 
/**
 * A fresh ID that also appears in the log line for this error.
 */
correlationId: string, };

/**
 * How this copy of MailSave gets new versions.
 */
export type InstallRoute = "inApp" | "packageManager" | "development";

/**
 * A newer release, as the window shows it.
 */
export type AvailableUpdate = { 
/**
 * The newer version, for example `0.2.0`.
 */
version: string, 
/**
 * The release page with its notes.
 */
notesUrl: string, 
/**
 * When it was published, RFC 3339, if the feed says.
 */
publishedAt: string | null, };

/**
 * The answer to "Check for updates".
 */
export type UpdateStatus = { 
/**
 * The running version.
 */
currentVersion: string, 
/**
 * How this copy gets updates.
 */
installRoute: InstallRoute, 
/**
 * The newer release, or `null` when up to date.
 */
available: AvailableUpdate | null, };

/**
 * The `update_available` event payload.
 *
 * Like every event it carries an ID and an increasing revision (spec 12).
 * The ID is the release version, so the window can tell a repeat of the
 * same offer from a new one.
 */
export type UpdateAvailableEvent = { 
/**
 * The release this event is about.
 */
id: string, 
/**
 * Increases with every event the shell sends.
 */
revision: number, 
/**
 * The running version.
 */
currentVersion: string, 
/**
 * How this copy gets updates.
 */
installRoute: InstallRoute, 
/**
 * The newer release.
 */
update: AvailableUpdate, };

/**
 * What `install_update` did.
 */
export type InstallOutcome = { "state": "installing", 
/**
 * The version being installed.
 */
version: string, } | { "state": "waitingForJob", 
/**
 * What to tell the person.
 */
message: string, };

/**
 * Facts about this build.
 */
export type AppInfo = { 
/**
 * Always "MailSave".
 */
name: string, 
/**
 * The running version, from the workspace `Cargo.toml`.
 */
version: string, 
/**
 * SPDX licence expression, for example `MIT OR Apache-2.0`.
 */
licence: string, 
/**
 * Short git commit of the build, or `unknown` outside a checkout.
 */
commit: string, 
/**
 * The project's home on GitHub.
 */
repository: string, 
/**
 * How this copy receives updates.
 */
installRoute: InstallRoute, };

/**
 * The three profiles a person can pick in the account form. Pinned
 * certificate is reached by accepting a certificate, not by picking it.
 */
export type SecurityChoice = "strict" | "legacy_tls" | "plaintext";

/**
 * How TLS starts on a connection that uses it.
 */
export type ConnectionChoice = "implicit_tls" | "starttls";

/**
 * Where the password is kept.
 */
export type PasswordStorage = "credential_store" | "session_only";

/**
 * The account form, as the window sends it to `save_account`. Has no
 * password field: the password is a separate, write-only argument.
 */
export type AccountForm = { 
/**
 * The account to change, or absent for a new account.
 */
id: string | null, 
/**
 * The name shown in lists.
 */
displayName: string, 
/**
 * An email address shown next to the account; only a label.
 */
emailLabel: string | null, 
/**
 * The mail server.
 */
host: string, 
/**
 * The port, or absent for the profile's usual one (AC-2).
 */
port: number | null, 
/**
 * The security profile.
 */
security: SecurityChoice, 
/**
 * How TLS starts. Ignored for Plaintext.
 */
connection: ConnectionChoice, 
/**
 * Keep a certificate pinned earlier, when editing a pinned account.
 */
keepPinnedCertificate: boolean, 
/**
 * The person has been shown what the chosen weak profile exposes and
 * agreed (SEC-5). Only needed when the account does not have that
 * profile yet.
 */
riskAccepted: boolean, 
/**
 * The login name.
 */
username: string, 
/**
 * Where the password is kept.
 */
passwordStorage: PasswordStorage, };

/**
 * One profile the form offers, with the engine's own words for what it
 * exposes, so the acknowledgement step shows exactly those (SEC-5).
 */
export type ProfileOption = { 
/**
 * The profile.
 */
choice: SecurityChoice, 
/**
 * Its name as people read it.
 */
name: string, 
/**
 * True for the profiles that need an acknowledgement and show a badge.
 */
weak: boolean, 
/**
 * What it exposes, in plain words; absent for Strict.
 */
exposure: string | null, };

/**
 * An account as shown in lists and sent to front ends: every setting, and
 * no secret (SE-2). Field names are camelCase and enum values are stable
 * strings (specification section 12).
 */
export type AccountSummary = { 
/**
 * The account's UUID.
 */
id: string, 
/**
 * The name shown in lists.
 */
displayName: string, 
/**
 * The email address label, if any.
 */
emailLabel: string | null, 
/**
 * The normalised host.
 */
host: string, 
/**
 * The port.
 */
port: number, 
/**
 * `strict`, `pinned`, `legacy_tls`, `legacy_tls_pinned` or `plaintext`.
 */
securityProfile: string, 
/**
 * `implicit_tls`, `starttls` or `plaintext`.
 */
transport: string, 
/**
 * True for Legacy TLS and Plaintext: show the permanent badge (SEC-5).
 */
weakSecurity: boolean, 
/**
 * The pinned certificate's fingerprint, colon-separated, if any.
 */
pinnedFingerprint: string | null, 
/**
 * When the person acknowledged a weak profile, if any.
 */
acknowledgedAt: string | null, 
/**
 * The login name.
 */
username: string, 
/**
 * `password` or `microsoft_oauth`.
 */
authMode: string, 
/**
 * The Microsoft tenant ID, if set.
 */
tenantId: string | null, 
/**
 * The Microsoft client ID, if set.
 */
clientId: string | null, 
/**
 * `credential_store` or `session_only`.
 */
secretStorage: string, 
/**
 * The last connection test, if any since the settings last changed.
 */
lastTest: LastTestSummary | null, 
/**
 * When the account was created.
 */
createdAt: string, 
/**
 * When the account was last changed.
 */
updatedAt: string, };

/**
 * The last connection test, for display.
 */
export type LastTestSummary = { 
/**
 * When it finished.
 */
testedAt: string, 
/**
 * Whether every phase passed.
 */
succeeded: boolean, 
/**
 * The phase it stopped at, if it failed.
 */
failedPhase: string | null, };

/**
 * An account that was saved, and what the person should know about it.
 */
export type SavedAccount = { 
/**
 * The account as now saved.
 */
account: AccountSummary, 
/**
 * Sentences to show, usually none.
 */
warnings: Array<string>, };

/**
 * An account that was removed.
 */
export type RemovedAccount = { 
/**
 * The removed account's ID.
 */
id: string, 
/**
 * Sentences to show, usually none.
 */
warnings: Array<string>, };

/**
 * Which account a report is about, and the security profile it was run
 * with (SEC-5: every report records the profile used).
 */
export type AccountRef = { 
/**
 * The account's UUID.
 */
id: string, 
/**
 * The account's display name.
 */
name: string, 
/**
 * The host and port, as `host:port`.
 */
server: string, 
/**
 * `strict`, `pinned`, `legacy_tls`, `legacy_tls_pinned` or `plaintext`.
 */
securityProfile: string, 
/**
 * The profile's name as people read it, for example "Legacy TLS".
 */
securityProfileName: string, 
/**
 * True for Legacy TLS and Plaintext: show the badge.
 */
weakSecurity: boolean, 
/**
 * What the weak profile exposes, in plain words; absent for Strict and
 * Pinned.
 */
exposure: string | null, };

/**
 * A server certificate's details, as the pinning step shows them (SEC-4).
 */
export type CertificateReport = { 
/**
 * Who the certificate says it is for.
 */
subject: string, 
/**
 * Who issued it.
 */
issuer: string, 
/**
 * Start of validity, RFC 3339.
 */
notBefore: string, 
/**
 * End of validity, RFC 3339.
 */
notAfter: string, 
/**
 * The DNS names and IP addresses it covers.
 */
names: Array<string>, 
/**
 * The algorithm it was signed with.
 */
signatureAlgorithm: string, 
/**
 * The kind of public key.
 */
keyAlgorithm: string, 
/**
 * The key size in bits, when known.
 */
keyBits: number | null, 
/**
 * True if it is signed by itself.
 */
selfSigned: boolean, 
/**
 * The SHA-256 fingerprint, colon-separated: the value a pin stores.
 */
sha256Fingerprint: string, };

/**
 * The security a connection actually used (SEC-5).
 */
export type SecurityReport = { 
/**
 * The profile the connection was made with.
 */
profile: string, 
/**
 * `implicit_tls`, `starttls` or `plaintext`.
 */
transport: string, 
/**
 * False only on a Plaintext connection.
 */
encrypted: boolean, 
/**
 * For example "TLS 1.3"; absent without encryption.
 */
tlsVersion: string | null, 
/**
 * The cipher suite's IANA name; absent without encryption.
 */
cipherSuite: string | null, 
/**
 * `rustls` or `OpenSSL`; absent without encryption.
 */
tlsLibrary: string | null, 
/**
 * The server's certificate, when it could be read.
 */
certificate: CertificateReport | null, };

/**
 * Advice about the security profile that would get past a failure. Never
 * applied automatically (SEC-1).
 */
export type SuggestionReport = { 
/**
 * `legacy_tls`, `pin_certificate`, `review_changed_certificate`,
 * `plaintext` or `local_tls_bridge`.
 */
code: string, 
/**
 * What it means for the person.
 */
text: string, };

/**
 * A connection attempt that stopped, ready to show.
 */
export type FailureReport = { 
/**
 * The phase that failed: `dns`, `tcp`, `tls`, `greeting`,
 * `capabilities`, `authentication` or `folder_listing`.
 */
phase: string, 
/**
 * A stable identifier of the cause, for example `certificate_rejected`.
 */
code: string, 
/**
 * What happened, as a sentence.
 */
message: string, 
/**
 * What the person can do next.
 */
remedy: string, 
/**
 * The profile that would work, when the failure is about security.
 */
suggestion: SuggestionReport | null, 
/**
 * The certificate the server presented, when the failure is about it.
 */
certificate: CertificateReport | null, 
/**
 * Why the certificate failed its check; empty for other failures.
 */
certificateProblems: Array<string>, 
/**
 * The fingerprint pinned on the account, when the server presented a
 * different certificate.
 */
pinnedFingerprint: string | null, };

/**
 * One phase of a connection test.
 */
export type PhaseReport = { 
/**
 * `dns`, `tcp`, `tls`, `greeting`, `capabilities`, `authentication` or
 * `folder_listing`.
 */
phase: string, 
/**
 * The phase as a person would call it, for example "signing in".
 */
description: string, 
/**
 * `passed`, `failed` or `not_reached`.
 */
outcome: string, 
/**
 * What the phase found, when there is something to say.
 */
detail: string | null, };

/**
 * How many times a server oddity of one kind was worked around.
 */
export type QuirkCount = { 
/**
 * The kind of oddity, for example `size_mismatch`.
 */
kind: string, 
/**
 * How often it happened.
 */
count: number, };

/**
 * One command name and how often it was sent.
 */
export type CommandCount = { 
/**
 * The command, for example `UID FETCH`.
 */
command: string, 
/**
 * How often it was sent.
 */
count: number, };

/**
 * The commands a session sent, and whether it kept the rule for source
 * mailboxes (IM-11, acceptance test A22).
 */
export type CommandReport = { 
/**
 * Each command name that was sent with how often, in the order of
 * first use. `UID FETCH` and `FETCH` are separate entries. Names only:
 * never arguments.
 */
sent: Array<CommandCount>, 
/**
 * True if every command was one a source mailbox allows.
 */
readOnly: boolean, 
/**
 * The commands that broke the rule. Always empty unless MailSave has a
 * bug; a non-empty list fails the use case.
 */
violations: Array<string>, };

/**
 * The result of a connection test (AC-3, AC-4).
 */
export type ConnectionTestReport = { 
/**
 * The account and the security profile the test ran with.
 */
account: AccountRef, 
/**
 * When the test finished, RFC 3339.
 */
testedAt: string, 
/**
 * True if every phase passed.
 */
succeeded: boolean, 
/**
 * The seven phases in order, each passed, failed or not reached.
 */
phases: Array<PhaseReport>, 
/**
 * Why it stopped, when it did.
 */
failure: FailureReport | null, 
/**
 * The security negotiated, when the connection got that far.
 */
security: SecurityReport | null, 
/**
 * The address that accepted the connection, when one did.
 */
address: string | null, 
/**
 * How the session was signed in: a mechanism name such as `PLAIN`, or
 * `preauthenticated`.
 */
signIn: string | null, 
/**
 * The capabilities that matter to MailSave, of those the server
 * advertised after sign-in.
 */
capabilities: Array<string>, 
/**
 * The sign-in mechanisms the server offered before sign-in.
 */
signInMethods: Array<string>, 
/**
 * How many folders the account has, when the listing worked.
 */
folderCount: number | null, 
/**
 * Server oddities that were worked around.
 */
quirks: Array<QuirkCount>, 
/**
 * The commands sent after the connection was secured. Absent when no
 * IMAP session was opened.
 */
commands: CommandReport | null, };

/**
 * What a look at the server's certificate found (SEC-4).
 */
export type CertificateInspection = { 
/**
 * The account and its current security profile.
 */
account: AccountRef, 
/**
 * True if the account's profile accepts the connection as it is, so
 * there is nothing to pin.
 */
accepted: boolean, 
/**
 * The certificate the server presented, when one was received.
 */
certificate: CertificateReport | null, 
/**
 * Why the connection was not accepted, when it was not.
 */
failure: FailureReport | null, 
/**
 * The fingerprint that may be pinned: present only when the server's
 * certificate failed its check or differs from the pinned one, which
 * are the cases pinning is for.
 */
pinnableFingerprint: string | null, };

/**
 * What the opt-in Legacy TLS diagnostic learned about a server.
 */
export type LegacyDiagnosisReport = { 
/**
 * The account. Its profile was not used and not changed.
 */
account: AccountRef, 
/**
 * The best protocol version the server agreed to, for example "TLS 1.0".
 */
tlsVersion: string, 
/**
 * True if that version is one only Legacy TLS allows.
 */
needsLegacyTls: boolean, 
/**
 * The cipher suite the server chose.
 */
cipherSuite: string, 
/**
 * The server's certificate, when it could be read.
 */
certificate: CertificateReport | null, 
/**
 * What the normal certificate check would find wrong; empty if it
 * would pass.
 */
certificateProblems: Array<string>, };

/**
 * What the opt-in Legacy TLS diagnostic found.
 */
export type DiagnosisOutcome = { "outcome": "diagnosed", 
/**
 * What it offered.
 */
report: LegacyDiagnosisReport, } | { "outcome": "failed", 
/**
 * Where and why.
 */
failure: FailureReport, };

/**
 * What the inventory of one folder found.
 */
export type FolderInventoryReport = { 
/**
 * `scanned`, `failed`, `not_selectable`, `cancelled` or `not_reached`
 * (an earlier failure ended the session).
 */
state: string, 
/**
 * The number of messages the server described.
 */
messages: number, 
/**
 * The sum of the sizes the server announced (`RFC822.SIZE`). The bytes
 * actually fetched later are authoritative (LG-4).
 */
announcedBytes: number, 
/**
 * Messages for which the server announced no size; they are not in
 * `announced_bytes`.
 */
messagesWithoutSize: number, 
/**
 * Messages the server listed but then gave no usable description of.
 */
undescribed: number, 
/**
 * The folder's UIDVALIDITY, if the server sent one (IM-3).
 */
uidValidity: number | null, 
/**
 * The UID the next new message will get, if the server said.
 */
uidNext: number | null, 
/**
 * Whether the server confirmed that the folder was opened read-only.
 * It is opened with `EXAMINE` either way, which cannot change it.
 */
readOnlyConfirmed: boolean | null, 
/**
 * Server oddities worked around while scanning this folder.
 */
quirks: Array<QuirkCount>, 
/**
 * Why the folder could not be scanned, when it could not.
 */
error: string | null, };

/**
 * One folder of an account (IM-4).
 */
export type FolderReport = { 
/**
 * The name for people.
 */
displayName: string, 
/**
 * The exact bytes of the name as the server sent it, in hexadecimal.
 * This, not the display name, identifies the folder.
 */
wireNameHex: string, 
/**
 * How the display name was obtained: `modified_utf7`, `raw_utf8` or
 * `undecodable` (the display name is then a lossy reading).
 */
nameEncoding: string, 
/**
 * The hierarchy delimiter, if the server reported one.
 */
delimiter: string | null, 
/**
 * How deep the folder sits: 0 for a top-level folder.
 */
depth: number, 
/**
 * The name attributes as sent, such as `\HasChildren`.
 */
attributes: Array<string>, 
/**
 * False for a folder that only groups others and cannot be opened.
 */
selectable: boolean, 
/**
 * The special-use role: `sent`, `drafts`, `trash`, `junk`, `archive`,
 * `all` or `flagged`.
 */
role: string | null, 
/**
 * Where the role came from: `special_use` and `xlist` are the server's
 * word; `name_heuristic` is a guess from the name, a suggestion only.
 */
roleSource: string | null, 
/**
 * `personal`, `other_users` or `shared`.
 */
namespace: string, 
/**
 * The folder's inventory, when one was asked for.
 */
inventory: FolderInventoryReport | null, };

/**
 * The totals of an inventory.
 */
export type InventoryTotals = { 
/**
 * Folders that were scanned completely.
 */
foldersScanned: number, 
/**
 * Folders that could not be scanned.
 */
foldersFailed: number, 
/**
 * Folders not scanned because the work was stopped or the session
 * ended.
 */
foldersNotScanned: number, 
/**
 * Messages described, over all scanned folders.
 */
messages: number, 
/**
 * Announced bytes, over all scanned folders.
 */
announcedBytes: number, };

/**
 * An account's folders, optionally with their inventory.
 */
export type FolderListReport = { 
/**
 * The account and the security profile used.
 */
account: AccountRef, 
/**
 * The security negotiated.
 */
security: SecurityReport, 
/**
 * The folders, in the order the server listed them.
 */
folders: Array<FolderReport>, 
/**
 * The totals, when an inventory was asked for.
 */
totals: InventoryTotals | null, 
/**
 * False if an inventory was asked for and any folder is missing from
 * it: one failed, the work was cancelled, or the session ended early.
 * Always true for a plain listing.
 */
complete: boolean, 
/**
 * True if the work was stopped at the person's request.
 */
cancelled: boolean, 
/**
 * Server oddities worked around while listing (not while scanning a
 * folder: those are on the folder).
 */
quirks: Array<QuirkCount>, 
/**
 * The commands sent, and the read-only check.
 */
commands: CommandReport, };

/**
 * What `list_folders` found: the folders, or the connection failure that
 * stopped it. A failure is a result to show, like a failed connection
 * test, not an error.
 */
export type FoldersOutcome = { "outcome": "listed", 
/**
 * The report.
 */
report: FolderListReport, } | { "outcome": "failed", 
/**
 * Where and why.
 */
failure: FailureReport, };

/**
 * Where a running inventory is: one folder, when its counting starts and
 * when it is done. Sent to a front end while the work runs; the final
 * [`FolderListReport`] is the one to trust (specification section 12:
 * events are hints, snapshots are authoritative).
 */
export type InventoryProgress = { 
/**
 * The folder's place in the listing, from 1.
 */
position: number, 
/**
 * How many folders the listing has.
 */
total: number, 
/**
 * `counting` when the folder is opened, `counted` once its inventory
 * is known (scanned, failed, not selectable, cancelled or not reached).
 */
stage: string, 
/**
 * The folder. Its `inventory` is set at the `counted` stage.
 */
folder: FolderReport, };

/**
 * The payload of [`INVENTORY_PROGRESS_EVENT`]. A hint: the final
 * `list_folders` answer is authoritative (spec section 12).
 */
export type InventoryProgressEvent = { 
/**
 * The operation the window chose when it asked for the inventory.
 */
operationId: string, 
/**
 * Increases with every event of the operation, from 1.
 */
revision: number, 
/**
 * One folder's stage.
 */
progress: InventoryProgress, };

/**
 * Where a backup goes: a new archive, or one that exists.
 */
export type ArchiveChoice = { "kind": "new", 
/**
 * The folder that will hold the archive.
 */
parent: string, 
/**
 * The archive's name.
 */
name: string, } | { "kind": "existing", 
/**
 * The archive folder.
 */
path: string, };

/**
 * The backup form, as the window sends it to `plan_backup`.
 */
export type BackupForm = { 
/**
 * The account to back up.
 */
accountId: string, 
/**
 * Where to.
 */
archive: ArchiveChoice, 
/**
 * The folders by name, or absent for every folder that can be opened
 * (the default, PL-5).
 */
folders: Array<string> | null, };

/**
 * What the archive folder picker is for.
 */
export type FolderPurpose = "new_archive_parent" | "existing_archive";

/**
 * An account as the plan saw it. No secrets (PL-1).
 */
export type AccountSnapshot = { 
/**
 * The account's ID.
 */
id: string, 
/**
 * Its display name.
 */
name: string, 
/**
 * The server's host name.
 */
host: string, 
/**
 * The server's port.
 */
port: number, 
/**
 * The user name used to sign in.
 */
username: string, 
/**
 * The security profile: `strict`, `pinned`, `legacy_tls`,
 * `legacy_tls_pinned` or `plaintext` (SEC-5).
 */
securityProfile: string, };

/**
 * The security a connection used, as stored in a plan or report (SEC-5).
 */
export type SecurityUsed = { 
/**
 * The profile the connection was made with.
 */
profile: string, 
/**
 * `implicit_tls`, `starttls` or `plaintext`.
 */
transport: string, 
/**
 * False only on a Plaintext connection.
 */
encrypted: boolean, 
/**
 * For example "TLS 1.3"; absent without encryption.
 */
tlsVersion: string | null, 
/**
 * The cipher suite's name; absent without encryption.
 */
cipherSuite: string | null, };

/**
 * A folder the plan leaves out, and why.
 */
export type SkippedFolder = { 
/**
 * The folder's name for people.
 */
displayName: string, 
/**
 * `not_selectable` (it only groups other folders), `not_selected`,
 * or `failed` (its inventory could not be read).
 */
reason: string, 
/**
 * The error, for `failed`.
 */
detail: string | null, };

/**
 * What the run is expected to involve. Every number here is an estimate
 * (PL-3, UI-1).
 */
export type PlanEstimate = { 
/**
 * Always true. Present so that nothing downstream can show these
 * numbers without the word "estimate" being available.
 */
isEstimate: boolean, 
/**
 * Messages on the server in the selected folders.
 */
messagesOnServer: number, 
/**
 * Messages the archive already holds.
 */
messagesAlreadyArchived: number, 
/**
 * Messages the run will fetch.
 */
messagesToFetch: number, 
/**
 * Their announced bytes.
 */
bytesToFetch: number, 
/**
 * How many of them have no announced size, so `bytesToFetch` is low
 * by an unknown amount.
 */
messagesWithoutSize: number, 
/**
 * How many are announced as larger than the per-message limit.
 */
messagesOverLimit: number, 
/**
 * Free space on the volume that holds the archive, if it could be
 * read.
 */
freeDiskBytes: number | null, 
/**
 * `ok`, `low` (less free space than the estimate needs, with a
 * margin) or `unknown`.
 */
diskSpace: string, };

/**
 * Something the person should read before running the plan.
 */
export type PlanWarning = { 
/**
 * A stable identifier, such as `low_disk_space` or `weak_security`.
 */
code: string, 
/**
 * The warning in words.
 */
message: string, };

/**
 * One folder of a plan, as a front end shows it before the person
 * confirms. Every count is from the captured inventory (PL-3).
 */
export type PlanFolderSummary = { 
/**
 * The folder's name for people.
 */
displayName: string, 
/**
 * The folder's special use (`trash`, `sent`...) when the server said
 * so, never guessed from the name.
 */
specialUse: string | null, 
/**
 * Messages the server listed.
 */
messagesOnServer: number, 
/**
 * Of those, how many the archive already holds.
 */
alreadyArchived: number, 
/**
 * Messages this run would fetch.
 */
messagesToFetch: number, 
/**
 * The sizes the server announced for them. An estimate.
 */
bytesToFetch: number, 
/**
 * Messages announced as larger than the per-message limit.
 */
messagesOverLimit: number, 
/**
 * Messages the server gave no size for.
 */
messagesWithoutSize: number, 
/**
 * False when the server did not confirm `[READ-ONLY]` on `EXAMINE`.
 */
readOnlyConfirmed: boolean, };

/**
 * A plan as a front end shows it for review (PL-1, PL-3): what would be
 * backed up, the estimate, the warnings and the security the planning
 * connection used. It leaves out what only the engine needs (the UID sets
 * and capabilities), so it stays small for a mailbox of any size.
 */
export type PlanSummary = { 
/**
 * The plan's ID.
 */
planId: string, 
/**
 * When the plan was made, UTC.
 */
createdAt: string, 
/**
 * The account, without secrets.
 */
account: AccountSnapshot, 
/**
 * The security the planning connection actually used.
 */
security: SecurityUsed, 
/**
 * True for Legacy TLS and Plaintext (SEC-5, SEC-6).
 */
weakSecurity: boolean, 
/**
 * The archive directory the run would write to.
 */
archivePath: string, 
/**
 * Whether that archive existed when the plan was made.
 */
archiveExists: boolean, 
/**
 * The largest message the run accepts, in bytes.
 */
maxMessageBytes: number, 
/**
 * The folders the run covers, in the server's order.
 */
folders: Array<PlanFolderSummary>, 
/**
 * The folders it leaves out, and why.
 */
skippedFolders: Array<SkippedFolder>, 
/**
 * The estimate.
 */
estimate: PlanEstimate, 
/**
 * What the person should read first.
 */
warnings: Array<PlanWarning>, };

/**
 * Why a plan could not be made, when the account or the server is the
 * reason: a result to show, like a failed connection test.
 */
export type PlanFailure = { 
/**
 * The failure class (RL-7): `auth`, `certificate`, `network`...
 */
class: string, 
/**
 * A stable identifier.
 */
code: string, 
/**
 * What happened.
 */
message: string, 
/**
 * What the person can do.
 */
remedy: string, 
/**
 * True when only the person can settle it (a password, a certificate,
 * a security profile).
 */
needsYou: boolean, };

/**
 * What `plan_backup` found.
 */
export type PlanOutcome = { "outcome": "planned", 
/**
 * What the backup would do.
 */
plan: PlanSummary, 
/**
 * The commands the planning session sent: reading commands only.
 */
commands: CommandReport, } | { "outcome": "failed", 
/**
 * Where and why.
 */
failure: PlanFailure, };

/**
 * The state of a job (specification section 11).
 */
export type JobState = "draft" | "planning" | "ready" | "queued" | "running" | "verifying" | "completed" | "completed_with_warnings" | "failed" | "pausing" | "paused" | "cancelling" | "cancelled" | "interrupted" | "needs_attention";

/**
 * A job as a front end receives it: plain values, camelCase JSON.
 */
export type JobSummary = { 
/**
 * The job's ID.
 */
id: string, 
/**
 * `backup` or `restore`.
 */
kind: string, 
/**
 * The state, as one of the stable words of [`JobState::as_str`].
 */
state: JobState, 
/**
 * The account's ID.
 */
accountId: string, 
/**
 * The account's display name when the job was created.
 */
accountName: string, 
/**
 * The archive directory.
 */
archivePath: string, 
/**
 * The job's place in the queue while it is queued.
 */
queuePosition: number | null, 
/**
 * `pause` or `cancel`, if one was asked for and not yet acted on.
 */
requested: string | null, 
/**
 * When the job was created, UTC.
 */
createdAt: string, 
/**
 * When it first started running.
 */
startedAt: string | null, 
/**
 * When it reached a final state.
 */
finishedAt: string | null, 
/**
 * A stable code for why it failed or needs attention.
 */
errorCode: string | null, 
/**
 * The same in words, with what the person can do.
 */
errorMessage: string | null, 
/**
 * True if the job can be continued with "resume".
 */
resumable: boolean, };

/**
 * One finished folder of a job as a front end receives it.
 */
export type JobFolderSummary = { 
/**
 * The folder's name for people.
 */
displayName: string, 
/**
 * `completed`, `failed`, `stopped`, `skipped` or `not_reached`.
 */
state: string, 
/**
 * Messages the server listed.
 */
discovered: number, 
/**
 * New messages stored.
 */
stored: number, 
/**
 * Messages the archive already had.
 */
alreadyPresent: number, 
/**
 * Archived messages whose flags were updated.
 */
flagsUpdated: number, 
/**
 * Planned messages that were gone when asked for.
 */
vanished: number, 
/**
 * Messages that could not be fetched or stored.
 */
failed: number, 
/**
 * Messages left for the next run.
 */
skipped: number, 
/**
 * Bytes of the new messages stored.
 */
bytesStored: number, 
/**
 * Why it failed or was skipped.
 */
error: string | null, };

/**
 * A job with its folders and plan, for the job detail.
 */
export type JobDetailView = { 
/**
 * The job.
 */
job: JobSummary, 
/**
 * The folders finished so far, in plan order.
 */
folders: Array<JobFolderSummary>, 
/**
 * The plan the job runs, if this version can read it.
 */
plan: PlanSummary | null, 
/**
 * True if this window is running the job, so "Stop now" can reach it.
 */
runningHere: boolean, };

/**
 * What became of a pause or cancel.
 */
export type StopOutcome = { 
/**
 * The job as it now stands.
 */
job: JobSummary, 
/**
 * True if the job changed at once (nobody was running it). False if
 * the request was recorded and the job acts on it at its next safe
 * boundary, after the message it is copying.
 */
immediate: boolean, };

/**
 * The message counts of a backup, each shown separately (UI-2).
 */
export type MessageCounts = { 
/**
 * Messages the server listed in the folders handled so far.
 */
discovered: number, 
/**
 * New messages stored in the archive by this run.
 */
stored: number, 
/**
 * Messages the archive already had.
 */
alreadyPresent: number, 
/**
 * Messages matched by content to an archived copy after the server
 * renumbered the folder (a UIDVALIDITY change).
 */
rebound: number, 
/**
 * Archived messages whose flags were brought up to date.
 */
flagsUpdated: number, 
/**
 * Messages that were in the plan and gone when they were asked for.
 */
vanished: number, 
/**
 * Messages that could not be fetched or stored. Each has a reason in
 * the report.
 */
failed: number, 
/**
 * Messages left for the next run: they arrived after the plan was
 * made, or the run was stopped before reaching them.
 */
skipped: number, };

/**
 * One snapshot of a backup's progress.
 */
export type BackupProgress = { 
/**
 * The job this is about.
 */
jobId: string, 
/**
 * Increases with every snapshot of a job, so a late one can be told
 * from a newer one.
 */
revision: number, 
/**
 * `connecting`, `copying`, `verifying` or `finished`.
 */
phase: string, 
/**
 * Folders in the plan.
 */
foldersTotal: number, 
/**
 * Folders finished, whatever their outcome.
 */
foldersDone: number, 
/**
 * The display name of the folder being worked on.
 */
currentFolder: string | null, 
/**
 * The message counts so far.
 */
messages: MessageCounts, 
/**
 * Messages still to look at, from the plan. An estimate.
 */
messagesPending: number, 
/**
 * Bytes stored by this run. Real.
 */
bytesStored: number, 
/**
 * Bytes the plan expects this run to download, from the sizes the
 * server announced. An estimate.
 */
bytesExpected: number, 
/**
 * Always true: `messagesPending` and `bytesExpected` come from the
 * plan and from sizes the server announced (UI-1, PL-3).
 */
totalsAreEstimates: boolean, 
/**
 * Bytes per second over the last few seconds, once that is meaningful.
 */
bytesPerSecond: number | null, 
/**
 * Seconds left at the current rate, once that is meaningful. Based on
 * the estimates above, so an estimate itself.
 */
secondsRemaining: number | null, 
/**
 * Seconds since the run started.
 */
secondsElapsed: number, };

/**
 * The payload of [`JOB_STATE_EVENT`].
 */
export type JobStateEvent = { 
/**
 * Increases with every event this process sends.
 */
revision: number, 
/**
 * The job as committed (DB-1).
 */
job: JobSummary, 
/**
 * While the job is queued: how many jobs are ahead of it, 0 meaning
 * only the one that is running now. Absent otherwise.
 */
waitingBehind: number | null, };

/**
 * The payload of [`JOB_PROGRESS_EVENT`].
 */
export type JobProgressEvent = { 
/**
 * Increases with every event this process sends.
 */
revision: number, 
/**
 * The snapshot. It has its own per-job revision too.
 */
progress: BackupProgress, };

/**
 * The payload of [`JOB_FINISHED_EVENT`]: this window has stopped working
 * on the job, whatever its state (completed, paused, failed...).
 */
export type JobFinishedEvent = { 
/**
 * Increases with every event this process sends.
 */
revision: number, 
/**
 * The job as it ended.
 */
job: JobSummary, 
/**
 * True if the job has a report to fetch with `get_report`.
 */
hasReport: boolean, 
/**
 * What went wrong with MailSave's own records, if anything did. The
 * job's own failures are in the job and the report.
 */
problem: string | null, };

/**
 * The message counts of one folder or of the whole job. All real.
 */
export type FolderCounts = { 
/**
 * Messages the server listed.
 */
discovered: number, 
/**
 * New messages stored by this run.
 */
stored: number, 
/**
 * Messages the archive already had.
 */
alreadyPresent: number, 
/**
 * Messages matched by content to an archived copy after the server
 * renumbered the folder.
 */
rebound: number, 
/**
 * Archived messages whose flags were brought up to date.
 */
flagsUpdated: number, 
/**
 * Planned messages that were gone when asked for (`source_vanished`).
 */
vanished: number, 
/**
 * Messages that could not be fetched or stored.
 */
failed: number, 
/**
 * Messages left for the next run.
 */
skipped: number, 
/**
 * Bytes of the new messages stored.
 */
bytesStored: number, };

/**
 * One folder of the report.
 */
export type BackupFolderReport = { 
/**
 * The folder's name for people.
 */
displayName: string, 
/**
 * The folder's exact name on the server, as lowercase hex.
 */
wireNameHex: string, 
/**
 * `completed` (read in full), `failed`, `stopped` (the run was paused,
 * cancelled or ended while in it), `skipped` (not read, see `error`)
 * or `not_reached`.
 */
state: string, 
/**
 * The source's UIDVALIDITY when the folder was read.
 */
epoch: number | null, 
/**
 * True if the server had renumbered the folder since the last backup,
 * so every message was fetched again and matched by content.
 */
epochChanged: boolean, 
/**
 * The folder's counts.
 */
counts: FolderCounts, 
/**
 * Messages that arrived after the plan was made. They are part of
 * `skipped` and belong to the next run.
 */
arrivedAfterPlan: number, 
/**
 * Archived messages of this folder that the server no longer has.
 * Their bytes are kept (RR-3). Only known after a completed scan.
 */
archivedButGoneFromServer: number | null, 
/**
 * Whether the server left the read state alone when a message was
 * fetched (LG-8): `passed`, `failed`, or `not_checked` when no unread
 * message was fetched.
 */
readStateCheck: string, 
/**
 * Why the folder failed or was skipped.
 */
error: string | null, };

/**
 * One message that was not stored, and why.
 */
export type MessageNote = { 
/**
 * The folder's name for people.
 */
folder: string, 
/**
 * The message's UID on the server.
 */
uid: number, 
/**
 * A stable identifier: `too_large`, `source_vanished`,
 * `server_refused`, `unreadable`, `body_missing`, `identity_conflict`
 * and so on.
 */
code: string, 
/**
 * The reason in words.
 */
reason: string, 
/**
 * The size the server announced, when it is known.
 */
announcedBytes: number | null, };

/**
 * How often a server oddity of one kind was worked around.
 */
export type QuirkSeen = { 
/**
 * The kind, for example `size_mismatch`.
 */
kind: string, 
/**
 * How often.
 */
count: number, };

/**
 * One command name and how often it was sent.
 */
export type CommandSent = { 
/**
 * The command, for example `UID FETCH`. Never its arguments.
 */
command: string, 
/**
 * How often.
 */
count: number, };

/**
 * The commands the job sent to the source (A22).
 */
export type CommandsUsed = { 
/**
 * Every command name with its count, over all connections of the job.
 */
sent: Array<CommandSent>, 
/**
 * True if every command was one that cannot change a mailbox.
 */
readOnly: boolean, 
/**
 * The commands that broke the rule. Always empty unless MailSave has
 * a bug, in which case the job is reported as failed.
 */
violations: Array<string>, };

/**
 * What the link to the server had to do to keep the job going.
 */
export type ConnectionStats = { 
/**
 * Connections opened, the first one included.
 */
connections: number, 
/**
 * Reads repeated after a lost connection.
 */
retries: number, 
/**
 * Times the server asked for less and the pace was lowered.
 */
throttled: number, 
/**
 * `NOOP`s sent to keep an idle session alive.
 */
keepalives: number, };

/**
 * One stored message that did not pass verification.
 */
export type VerificationProblem = { 
/**
 * The folder's name for people.
 */
folder: string, 
/**
 * The message's hash, which names its file.
 */
objectHash: string, 
/**
 * What is wrong.
 */
problem: string, };

/**
 * What was checked after the run (specification 4.2 step 5).
 */
export type VerificationReport = { 
/**
 * `exact`: each message was read back from disk and its SHA-256
 * compared with the hash it is stored under (V4).
 */
level: string, 
/**
 * `this_run`: the messages this run stored. `mailsave verify` checks
 * the whole archive.
 */
scope: string, 
/**
 * Messages checked.
 */
messagesChecked: number, 
/**
 * Of those, how many matched.
 */
messagesIntact: number, 
/**
 * The ones that did not, up to [`MAX_LISTED_MESSAGES`].
 */
problems: Array<VerificationProblem>, 
/**
 * True if every folder in scope was read in full, as the archive
 * itself recorded it.
 */
inventoryComplete: boolean, };

/**
 * Why the job stopped, when it did not complete.
 */
export type ReportError = { 
/**
 * The class of the failure (RL-7): `auth`, `certificate`,
 * `tls_version`, `quota`, `permission`, `protocol`, `throttling`,
 * `network` or `storage`.
 */
class: string, 
/**
 * A stable identifier.
 */
code: string, 
/**
 * What happened.
 */
message: string, 
/**
 * What the person can do.
 */
remedy: string, };

/**
 * The report of a backup job.
 */
export type BackupReport = { 
/**
 * The version of this JSON form.
 */
reportVersion: number, 
/**
 * The job.
 */
jobId: string, 
/**
 * How the run ended: `completed`, `completed_with_warnings`, `failed`,
 * `paused`, `cancelled`, `needs_attention` or `interrupted`.
 */
outcome: string, 
/**
 * The account, without secrets.
 */
account: AccountSnapshot, 
/**
 * The archive directory.
 */
archivePath: string, 
/**
 * The archive's own ID.
 */
archiveId: string | null, 
/**
 * The archive's ID for this run, which is also its journal's name.
 */
archiveRunId: string | null, 
/**
 * When the run started, UTC.
 */
startedAt: string, 
/**
 * When it ended, UTC.
 */
finishedAt: string, 
/**
 * How long it took.
 */
secondsElapsed: number, 
/**
 * The security profile the account is set to (SEC-5).
 */
securityProfile: string, 
/**
 * The security the connection actually used, if one was made.
 */
security: SecurityUsed | null, 
/**
 * True for Legacy TLS and Plaintext.
 */
weakSecurity: boolean, 
/**
 * Advice that follows from the run; after a weak profile, to change
 * the password (SEC-6).
 */
recommendations: Array<string>, 
/**
 * The counts over all folders.
 */
totals: FolderCounts, 
/**
 * Folder by folder, in plan order.
 */
folders: Array<BackupFolderReport>, 
/**
 * Messages that could not be fetched or stored, with reasons.
 */
failures: Array<MessageNote>, 
/**
 * Failed messages beyond the ones listed.
 */
failuresNotListed: number, 
/**
 * Messages that were in the plan and gone when asked for.
 */
vanished: Array<MessageNote>, 
/**
 * Vanished messages beyond the ones listed.
 */
vanishedNotListed: number, 
/**
 * Server oddities that were worked around, by kind.
 */
quirks: Array<QuirkSeen>, 
/**
 * The commands sent, and the read-only check.
 */
commands: CommandsUsed, 
/**
 * Reconnects, retries and throttling.
 */
connection: ConnectionStats, 
/**
 * What was verified after the run. Absent when the run did not get
 * that far.
 */
verification: VerificationReport | null, 
/**
 * True if the archive's latest run for this account read every folder
 * in full. Until then the archive is usable but incomplete.
 */
archiveComplete: boolean, 
/**
 * Things the person should read.
 */
warnings: Array<string>, 
/**
 * Why the job stopped, when it did not complete.
 */
error: ReportError | null, };

/**
 * A report file format.
 */
export type ReportFormat = "json" | "csv";

/**
 * A report that was written to a file.
 */
export type ExportedReport = { 
/**
 * Where it was written.
 */
path: string, 
/**
 * In which format.
 */
format: ReportFormat, 
/**
 * How many bytes.
 */
bytes: number, };

/**
 * One backup run, as a summary shows it.
 */
export type RunSummary = { 
/**
 * The run's ID, also its journal's name.
 */
id: string, 
/**
 * The run's place in the archive's history, from 1.
 */
sequence: number, 
/**
 * When it started, UTC.
 */
startedAt: string, 
/**
 * When it ended, if it did.
 */
finishedAt: string | null, 
/**
 * `running`, `completed`, `completed_with_warnings`, `failed`,
 * `cancelled` or `interrupted`.
 */
status: string, 
/**
 * True only if every folder in scope was read in full.
 */
inventoryComplete: boolean, 
/**
 * New messages the run stored.
 */
messagesStored: number, 
/**
 * Their bytes.
 */
bytesStored: number, 
/**
 * Messages the run could not store.
 */
messagesFailed: number, 
/**
 * The security profile the run's connection used (SEC-5).
 */
securityProfile: string, 
/**
 * What the run left for the person to read.
 */
warnings: Array<string>, };

/**
 * One archived folder.
 */
export type ArchivedFolderSummary = { 
/**
 * The folder's name for people.
 */
displayName: string, 
/**
 * The folder's exact name on the server, as lowercase hex.
 */
wireNameHex: string, 
/**
 * How deep the folder sits in the tree: 0 for a top-level folder.
 */
depth: number, 
/**
 * The special-use role, if the server declared one.
 */
specialUse: string | null, 
/**
 * Messages archived in the folder.
 */
messages: number, 
/**
 * Of those, how many the server still had at the last completed scan.
 */
onServer: number, 
/**
 * Of those, how many the server no longer has. They are kept.
 */
goneFromServer: number, 
/**
 * The bytes of the folder's messages.
 */
bytes: number, 
/**
 * How the folder's most recent scan ended: `completed`, `failed`,
 * `interrupted` or `scanning`. Absent if it was never scanned.
 */
lastScan: string | null, };

/**
 * One archived account with its folders.
 */
export type ArchivedAccountSummary = { 
/**
 * The account's ID.
 */
id: string, 
/**
 * Its label.
 */
label: string, 
/**
 * The server it was backed up from, as `host:port`.
 */
server: string, 
/**
 * The user name used.
 */
username: string, 
/**
 * True if the latest run finished and read every folder in full.
 */
complete: boolean, 
/**
 * The latest run of this account.
 */
lastRun: RunSummary | null, 
/**
 * How many runs this account has had.
 */
runs: number, 
/**
 * The folders, in the order first stored.
 */
folders: Array<ArchivedFolderSummary>, };

/**
 * A whole archive.
 */
export type ArchiveSummary = { 
/**
 * The archive directory.
 */
path: string, 
/**
 * The archive's own ID.
 */
archiveId: string, 
/**
 * The format version of the archive.
 */
formatVersion: number, 
/**
 * When the archive was created, UTC.
 */
createdAt: string, 
/**
 * Distinct messages stored (the same bytes in two folders count once).
 */
storedMessages: number, 
/**
 * The bytes those take on disk.
 */
storedBytes: number, 
/**
 * True if every archived account is complete, and there is one.
 */
complete: boolean, 
/**
 * The archived accounts.
 */
accounts: Array<ArchivedAccountSummary>, };

/**
 * An archive MailSave has used, for `mailsave archives list`.
 */
export type KnownArchive = { 
/**
 * The archive directory.
 */
path: string, 
/**
 * Its summary, when it can be opened.
 */
summary: ArchiveSummary | null, 
/**
 * Why it cannot be opened, when it cannot.
 */
problem: string | null, };

/**
 * One archived message that failed verification, ready for JSON.
 */
export type VerifyFinding = { 
/**
 * The message's hash, which names its file.
 */
objectHash: string, 
/**
 * The file's path inside the archive.
 */
path: string, 
/**
 * `missing`, `corrupt` or `unreadable`.
 */
problem: string, 
/**
 * What was found, for `corrupt` and `unreadable`.
 */
detail: string | null, 
/**
 * How many archived messages point at this file and are affected.
 */
messagesAffected: number, };

/**
 * The result of verifying a whole archive, ready for JSON (VF-1, AF-10).
 */
export type VerifySummary = { 
/**
 * True when every message the index refers to is present and matches
 * its hash, and the index itself is sound.
 */
clean: boolean, 
/**
 * The level reached for the messages that passed: `exact`, meaning
 * every byte was read and hashed (V4).
 */
level: string, 
/**
 * Distinct messages examined.
 */
messagesChecked: number, 
/**
 * Of those, how many are intact.
 */
messagesIntact: number, 
/**
 * Message files that are not there.
 */
missing: number, 
/**
 * Message files whose content does not match their hash.
 */
corrupt: number, 
/**
 * Message files that could not be examined.
 */
unreadable: number, 
/**
 * Archived messages (occurrences) that cannot be restored exactly
 * because of the above.
 */
messagesAffected: number, 
/**
 * Each problem, in hash order.
 */
problems: Array<VerifyFinding>, 
/**
 * Complete message files the index does not refer to: left by a write
 * that was cut short. Harmless; the next backup adopts them.
 */
orphans: Array<string>, 
/**
 * Other files found among the messages. Not part of the archive.
 */
foreignFiles: Array<string>, 
/**
 * Problems with the index itself.
 */
indexProblems: Array<string>, };

/**
 * The payload of [`VERIFY_PROGRESS_EVENT`]. Real counts (UI-1).
 */
export type VerifyProgressEvent = { 
/**
 * The operation ID the window chose when it asked for the check.
 */
operationId: string, 
/**
 * Increases with every event this process sends.
 */
revision: number, 
/**
 * Messages read and hashed so far.
 */
messagesChecked: number, 
/**
 * Messages the index refers to.
 */
messagesTotal: number, };

/**
 * One explicit rule: this archived folder goes to that destination name.
 */
export type ExplicitMap = { 
/**
 * The archived folder's display name, in full.
 */
source: string, 
/**
 * The destination folder's name, in full, as the destination spells
 * it (with the destination's delimiter).
 */
destination: string, };

/**
 * Where restored folders go and which mail is left out. The choices of
 * spec 4.3 steps 3 and 5; the engine's defaults are all `false`, no root,
 * no rules, and `useRoles` on.
 */
export type MappingForm = { 
/**
 * A new folder to put everything under, such as "Restored Mail".
 * Empty or absent keeps the original names.
 */
root: string | null, 
/**
 * "This archived folder goes to that destination folder". A rule
 * settles a mapping conflict and overrides everything else.
 */
rules: Array<ExplicitMap>, 
/**
 * Sent, Drafts, Trash and the like go to the destination's own folder
 * of that role, whatever it is called there (IM-12).
 */
useRoles: boolean, 
/**
 * Restore the Trash folder too.
 */
includeTrash: boolean, 
/**
 * Restore the Junk folder too.
 */
includeJunk: boolean, 
/**
 * Restore messages that were marked as deleted too.
 */
includeDeleted: boolean, 
/**
 * Only mail that was still on the source at the last backup.
 */
onlyPresent: boolean, 
/**
 * Bring the flags of mail restored earlier up to date (FS-1).
 */
syncFlags: boolean, };

/**
 * What `plan_restore` takes.
 */
export type RestoreForm = { 
/**
 * The archive folder, as a full path.
 */
archivePath: string, 
/**
 * Which archived account, by its ID in the archive. Needed only when
 * the archive holds several.
 */
archivedAccount: string | null, 
/**
 * The saved account to restore into.
 */
destinationAccountId: string, 
/**
 * The archived folders to restore, by name; `null` for all.
 */
folders: Array<string> | null, 
/**
 * Where they go.
 */
mapping: MappingForm, };

/**
 * The archived account a restore reads from. It is described by what the
 * archive recorded; the source server is not contacted (journey 4.3).
 */
export type ArchivedSource = { 
/**
 * The account's ID at the time of the backup.
 */
id: string, 
/**
 * Its label.
 */
name: string, 
/**
 * Its server.
 */
host: string, 
/**
 * Its port.
 */
port: number, 
/**
 * Its user name.
 */
username: string, };

/**
 * What the person chose (PL-1, PL-5).
 */
export type RestorePolicies = { 
/**
 * The folders asked for by name. Empty means every archived folder,
 * minus Trash and Junk unless included below.
 */
folders: Array<string>, 
/**
 * Restore the Trash folder too.
 */
includeTrash: boolean, 
/**
 * Restore the Junk folder too.
 */
includeJunk: boolean, 
/**
 * Restore messages that were marked `\Deleted` when backed up. The
 * mark itself is never set at a destination (IM-10).
 */
includeDeleted: boolean, 
/**
 * Restore only messages that were still on the source at the last
 * backup. By default every preserved message is restored.
 */
onlyPresent: boolean, 
/**
 * Put everything under this new top-level folder.
 */
root: string | null, 
/**
 * Explicit folder rules, as given.
 */
map: Array<ExplicitMap>, 
/**
 * Whether folder roles pre-fill the mapping (IM-12).
 */
useRoles: boolean, 
/**
 * Flag sync (FS-1): on a rerun, bring the flags of messages MailSave
 * itself added in line with the archive's. Never touches a message
 * that was already there, one whose flags somebody changed at the
 * destination, or `\\Deleted`. A plan stored before this existed
 * reads as "off".
 */
syncFlags: boolean, };

/**
 * One archived folder and where it goes.
 */
export type PlannedRestoreFolder = { 
/**
 * The archived folder's exact name, in hex.
 */
sourceWireNameHex: string, 
/**
 * Its name for people.
 */
sourceDisplayName: string, 
/**
 * The archive's own UIDVALIDITY for the folder.
 */
sourceUidValidity: number, 
/**
 * The highest archive UID at planning time: the captured inventory.
 */
sourceHighestUid: number, 
/**
 * The destination folder's exact name, in hex.
 */
destinationWireNameHex: string, 
/**
 * Its name for people.
 */
destinationDisplayName: string, 
/**
 * Whether the destination folder exists already. If not, it is
 * created when the plan is run, never before.
 */
destinationExists: boolean, 
/**
 * How the destination was chosen: `explicit`, `role`, `name` and so
 * on.
 */
mappedBy: string, 
/**
 * The destination folder's UIDVALIDITY when the plan was made.
 */
destinationEpoch: number | null, 
/**
 * Messages in the destination folder when the plan was made.
 */
destinationMessages: number, 
/**
 * Archived messages in scope.
 */
messages: number, 
/**
 * Their bytes.
 */
bytes: number, 
/**
 * Of those, the ones an earlier restore already put there, as far as
 * MailSave's own record goes.
 */
alreadyRestored: number, 
/**
 * Left out because they were marked `\Deleted` when backed up.
 */
skippedDeleted: number, 
/**
 * Left out because they were gone from the source at the last backup
 * and only present ones were asked for.
 */
skippedNotPresent: number, 
/**
 * In scope but larger than the destination accepts.
 */
overLimit: number, 
/**
 * Restored earlier by MailSave and no longer in the destination
 * folder: they are copied again (MT-7).
 */
toCopyAgain: number, 
/**
 * Added earlier by MailSave, with other flags in the archive now
 * than MailSave set: candidates for flag sync, if it is on (FS-1).
 * Those whose flags were changed at the destination are skipped when
 * the plan is run, so this is an upper limit.
 */
flagsToSync: number, };

/**
 * An archived folder that is not restored, and why.
 */
export type UnselectedFolder = { 
/**
 * Its name for people.
 */
displayName: string, 
/**
 * `trash`, `junk`, `all_mail` or `not_selected`.
 */
reason: string, 
/**
 * How many messages it holds.
 */
messages: number, };

/**
 * The kind of a mapping problem.
 */
export type ConflictKind = "name_contains_delimiter" | "hierarchy_not_representable" | "two_into_one" | "look_alike" | "destination_not_selectable" | "parent_cannot_hold_folders" | "name_not_readable" | "invalid_name" | "unknown_source";

/**
 * A mapping the rules cannot make safely. The plan does not run until an
 * explicit rule settles it.
 */
export type MappingConflict = { 
/**
 * What kind of problem.
 */
kind: ConflictKind, 
/**
 * The archived folders concerned, by display name.
 */
folders: Array<string>, 
/**
 * What is wrong and what to do, as sentences.
 */
message: string, };

/**
 * The plan's totals. All of them are estimates.
 */
export type RestoreEstimate = { 
/**
 * Always true: see the module notes.
 */
isEstimate: boolean, 
/**
 * Archived messages in scope.
 */
messagesInScope: number, 
/**
 * Their bytes.
 */
bytesInScope: number, 
/**
 * Already restored by an earlier run, by MailSave's record.
 */
alreadyRestored: number, 
/**
 * The most that can be added: in scope minus already restored.
 * Messages found at the destination by content reduce it further.
 */
messagesToAddAtMost: number, 
/**
 * Messages already in the destination folders that are used.
 */
destinationMessages: number, 
/**
 * Destination folders that will be created.
 */
foldersToCreate: number, 
/**
 * In-scope messages over the destination's size limit.
 */
overLimit: number, 
/**
 * Restored earlier and gone from the destination since: copied again.
 */
toCopyAgain: number, 
/**
 * Messages whose flags a flag sync would look at (an upper limit).
 */
flagsToSync: number, };

/**
 * Something the person should know before running the plan.
 */
export type RestoreWarning = { 
/**
 * A stable identifier.
 */
code: string, 
/**
 * The warning, as a sentence.
 */
message: string, };

/**
 * The plan of one restore.
 */
export type RestorePlan = { 
/**
 * [`RESTORE_PLAN_VERSION`].
 */
planVersion: number, 
/**
 * The plan's own ID.
 */
planId: string, 
/**
 * When it was made, RFC 3339.
 */
createdAt: string, 
/**
 * Where the archive is.
 */
archivePath: string, 
/**
 * The archive's ID. A run refuses another archive at the same path.
 */
archiveId: string, 
/**
 * The archived account that is restored.
 */
source: ArchivedSource, 
/**
 * The destination account, without secrets.
 */
destination: AccountSnapshot, 
/**
 * The security of the connection the plan was made over (SEC-5).
 */
security: SecurityUsed, 
/**
 * The destination's capabilities, upper case.
 */
capabilities: Array<string>, 
/**
 * The destination's hierarchy delimiter.
 */
destinationDelimiter: string | null, 
/**
 * What the person chose.
 */
policies: RestorePolicies, 
/**
 * The largest message the destination says it accepts
 * (`APPENDLIMIT`), if it says.
 */
appendLimit: number | null, 
/**
 * The largest message MailSave handles in memory.
 */
maxMessageBytes: number, 
/**
 * What "verified" will mean at this destination, in words (VF-2).
 */
verificationTarget: string, 
/**
 * The folders, in the order they are restored.
 */
folders: Array<PlannedRestoreFolder>, 
/**
 * Archived folders that are not restored.
 */
unselectedFolders: Array<UnselectedFolder>, 
/**
 * Mappings that need an explicit decision. A plan with any does not
 * run (acceptance test A24).
 */
conflicts: Array<MappingConflict>, 
/**
 * The totals.
 */
estimate: RestoreEstimate, 
/**
 * Things to know.
 */
warnings: Array<RestoreWarning>, };

/**
 * What `plan_restore` returns. A destination that cannot be reached is a
 * result, not an error, as for a backup's plan.
 */
export type RestorePlanOutcome = { "outcome": "planned", 
/**
 * The plan: every folder's destination, the counts, the conflicts
 * that need a decision and the warnings.
 */
plan: RestorePlan, 
/**
 * What planning sent to the destination: reading commands only.
 */
commands: CommandReport, } | { "outcome": "failed", 
/**
 * What went wrong and what to do.
 */
failure: PlanFailure, };

/**
 * What happened to the messages of a folder, or of the whole run.
 */
export type RestoreCounts = { 
/**
 * Archived messages in scope.
 */
inScope: number, 
/**
 * Added to the destination by this run.
 */
added: number, 
/**
 * Bytes of the added messages.
 */
bytesAdded: number, 
/**
 * Already put there by an earlier run and still there.
 */
alreadyRestored: number, 
/**
 * Found at the destination by content, left as they are.
 */
matchedExisting: number, 
/**
 * Of the matched ones, those whose flags or date differ from the
 * archive's. Reported, never changed.
 */
matchedWithDifferentMetadata: number, 
/**
 * Left out: marked `\Deleted` when backed up.
 */
skippedDeleted: number, 
/**
 * Left out: gone from the source at the last backup.
 */
skippedNotPresent: number, 
/**
 * Not restored. Each is listed in the report.
 */
failed: number, 
/**
 * Sent, with an outcome nobody knows. Never retried blindly.
 */
unresolved: number, 
/**
 * Added and fetched back with the same bytes (V4).
 */
verifiedExact: number, 
/**
 * Added and fetched back equivalent by signature (V3).
 */
verifiedEquivalent: number, 
/**
 * Added and seen with the expected date and flags only (V2).
 */
verifiedMetadata: number, 
/**
 * Added, and nothing beyond the server's OK is known (V1).
 */
acknowledgedOnly: number, 
/**
 * Added, but the flags or the date came back different.
 */
metadataNotPreserved: number, 
/**
 * Found at the destination after an upload whose answer never
 * arrived, and taken as that upload instead of being sent again
 * (9.5 step 5). Their origin is not certain, so they are treated
 * like mail that was already there.
 */
adopted: number, 
/**
 * Accepted by an earlier run that was stopped before it could check
 * them, and checked by this one.
 */
verifiedLater: number, 
/**
 * Flag sync: messages MailSave added whose flags it changed to
 * follow the archive's.
 */
flagsUpdated: number, 
/**
 * Flag sync: messages left alone because their flags were changed at
 * the destination by somebody else (FS-2).
 */
flagsChangedElsewhere: number, 
/**
 * Flag sync: messages that did not keep every flag that was set.
 */
flagsNotKept: number, 
/**
 * Flag sync: changes the destination refused.
 */
flagsRefused: number, };

/**
 * A snapshot of a running restore, for a progress display (RL-8).
 */
export type RestoreProgress = { 
/**
 * The job.
 */
jobId: string, 
/**
 * Goes up with every snapshot; drop late ones by it.
 */
revision: number, 
/**
 * `connecting`, `copying` or `finishing`.
 */
phase: string, 
/**
 * Folders in the plan.
 */
foldersTotal: number, 
/**
 * Folders finished.
 */
foldersDone: number, 
/**
 * The folder in hand, by its archived name.
 */
currentFolder: string | null, 
/**
 * What happened so far.
 */
counts: RestoreCounts, 
/**
 * Messages in scope by the plan's estimate.
 */
messagesExpected: number, 
/**
 * Bytes in scope by the plan's estimate.
 */
bytesExpected: number, 
/**
 * Always true: the totals come from the plan (PL-3).
 */
totalsAreEstimates: boolean, 
/**
 * Upload speed over the last seconds, once it can be measured.
 */
bytesPerSecond: number | null, 
/**
 * Seconds since the run started.
 */
secondsElapsed: number, };

/**
 * The payload of [`RESTORE_PROGRESS_EVENT`]: a snapshot of a running
 * restore. Real counts; the totals come from the plan and say so (UI-1).
 */
export type RestoreProgressEvent = { 
/**
 * Increasing across every job event of this process.
 */
revision: number, 
/**
 * The snapshot. It names its job.
 */
progress: RestoreProgress, };

/**
 * One folder of the run.
 */
export type RestoreFolderReport = { 
/**
 * The archived folder.
 */
sourceDisplayName: string, 
/**
 * The destination folder.
 */
destinationDisplayName: string, 
/**
 * The destination folder's exact name, in hex.
 */
destinationWireNameHex: string, 
/**
 * `completed`, `failed`, `stopped` or `not_reached`.
 */
state: string, 
/**
 * Whether this run created the destination folder.
 */
created: boolean, 
/**
 * The destination folder's UIDVALIDITY during the run.
 */
destinationEpoch: number | null, 
/**
 * What happened to its messages.
 */
counts: RestoreCounts, 
/**
 * Why the folder failed or stopped, if it did.
 */
error: string | null, };

/**
 * One message that needs a person's eye.
 */
export type RestoreNote = { 
/**
 * The archived folder.
 */
folder: string, 
/**
 * The message's UID in the archive.
 */
archiveUid: number, 
/**
 * The hash of its bytes.
 */
objectHash: string, 
/**
 * A stable identifier of what happened.
 */
code: string, 
/**
 * What happened, as a sentence.
 */
reason: string, };

/**
 * The commands the run sent to the destination.
 */
export type DestinationCommands = { 
/**
 * Each command name with how often it was sent. Names only.
 */
sent: Array<CommandSent>, 
/**
 * True if nothing but reading, `CREATE` and `APPEND` was sent, and,
 * only in a run that was asked to sync flags, `SELECT` and
 * `UID STORE` adding or removing flags of messages MailSave added.
 * Nothing was deleted or expunged, and no message MailSave did not
 * add was changed.
 */
withinDestinationRule: boolean, 
/**
 * Commands that broke the rule. Empty unless MailSave has a bug.
 */
violations: Array<string>, };

/**
 * What the verification of the run amounts to.
 */
export type RestoreVerification = { 
/**
 * The version of the equivalence signature used for V3.
 */
signatureVersion: number, 
/**
 * Whether the destination kept the bytes of the messages that were
 * checked: `yes`, `no`, `mostly` (some came back changed, VF-6) or
 * `unknown` when nothing was fetched back.
 */
bytePreserving: string, 
/**
 * The level every added message reached at least, as a word:
 * `exact`, `equivalent`, `metadata`, `acknowledged` or `none` when
 * nothing was added.
 */
lowestLevel: string, 
/**
 * True only under the conditions of VF-5 (see the module notes).
 */
fullyVerified: boolean, 
/**
 * The verdict, as a sentence for the person.
 */
summary: string, };

/**
 * The report of one restore run.
 */
export type RestoreReport = { 
/**
 * [`RESTORE_REPORT_VERSION`].
 */
reportVersion: number, 
/**
 * Always `restore`, so a reader can tell the report kinds apart.
 */
kind: string, 
/**
 * The job.
 */
jobId: string, 
/**
 * `completed`, `completed_with_warnings`, `paused`, `cancelled`,
 * `failed` or `needs_attention`.
 */
outcome: string, 
/**
 * Where the archive is.
 */
archivePath: string, 
/**
 * The archive's ID.
 */
archiveId: string, 
/**
 * The archived account that was restored.
 */
source: ArchivedSource, 
/**
 * The destination account.
 */
destination: AccountSnapshot, 
/**
 * When the run started, RFC 3339.
 */
startedAt: string, 
/**
 * When it ended.
 */
finishedAt: string, 
/**
 * How long it took.
 */
secondsElapsed: number, 
/**
 * The security of the last connection (SEC-5).
 */
security: SecurityUsed | null, 
/**
 * True if the connection does not protect the password well.
 */
weakSecurity: boolean, 
/**
 * The totals over all folders.
 */
totals: RestoreCounts, 
/**
 * The folders, in plan order.
 */
folders: Array<RestoreFolderReport>, 
/**
 * Messages that were not restored, up to [`MAX_LISTED`].
 */
failures: Array<RestoreNote>, 
/**
 * How many more failed than are listed.
 */
failuresNotListed: number, 
/**
 * Messages whose outcome is unknown, up to [`MAX_LISTED`].
 */
unresolved: Array<RestoreNote>, 
/**
 * How many more are unresolved than are listed.
 */
unresolvedNotListed: number, 
/**
 * Server oddities met.
 */
quirks: Array<QuirkSeen>, 
/**
 * The commands sent to the destination.
 */
commands: DestinationCommands, 
/**
 * Connections, retries and throttling.
 */
connection: ConnectionStats, 
/**
 * What the verification amounts to.
 */
verification: RestoreVerification, 
/**
 * Things to know.
 */
warnings: Array<string>, 
/**
 * Why the run ended early, if it did.
 */
error: ReportError | null, };

/**
 * How the mail travels in a migration (spec 4.4 step 2).
 */
export type MigrationRoute = { "mode": "viaArchive", 
/**
 * The archive: a new one, or one from an earlier pass.
 */
archive: ArchiveChoice, } | { "mode": "direct", 
/**
 * Forget what earlier direct migrations between these two accounts
 * fetched, and look at every message again.
 */
startOver: boolean, };

/**
 * What `plan_migration` and `run_migration` take.
 */
export type MigrationForm = { 
/**
 * The saved account to copy from.
 */
sourceAccountId: string, 
/**
 * The saved account to copy into.
 */
destinationAccountId: string, 
/**
 * How the mail travels.
 */
route: MigrationRoute, 
/**
 * The source folders to migrate, by name; `null` for all.
 */
folders: Array<string> | null, 
/**
 * Where they go.
 */
mapping: MappingForm, };

/**
 * Which of the two servers a result is about.
 */
export type Side = "source" | "destination";

/**
 * What `plan_migration` returns.
 */
export type MigrationPlanOutcome = { "outcome": "planned", 
/**
 * What would be fetched from the source.
 */
source: PlanSummary, 
/**
 * What planning sent to the source: reading commands only.
 */
commands: CommandReport, 
/**
 * Where each folder would go, when it can be known already: the
 * migration goes through an archive that exists and holds this
 * source. Otherwise `null`: the mapping is worked out from the
 * mail once it is fetched, and a conflict stops the migration
 * before anything is added.
 */
destination: RestorePlan | null, 
/**
 * For a direct migration, the most that is kept on this computer
 * at a time.
 */
spoolBytes: number | null, } | { "outcome": "failed", 
/**
 * Which one.
 */
side: Side, 
/**
 * What went wrong and what to do.
 */
failure: PlanFailure, };

/**
 * The part of a migration that is in hand.
 */
export type MigrationStep = { "step": "backingUp" } | { "step": "restoring" } | { "step": "deliveringLeftover" } | { "step": "fetching", 
/**
 * The round, from 1.
 */
round: number, 
/**
 * The most this round stores on this computer.
 */
budgetBytes: number, } | { "step": "delivering", 
/**
 * The round, from 1.
 */
round: number, } | { "step": "removed", 
/**
 * Message files removed.
 */
messages: number, 
/**
 * Their size.
 */
bytes: number, 
/**
 * Message files kept because they are not safely delivered yet.
 */
keptMessages: number, };

/**
 * The payload of [`MIGRATION_STEP_EVENT`]. A hint: the jobs and what
 * `run_migration` returns are the truth.
 */
export type MigrationStepEvent = { 
/**
 * The ID the window gave `run_migration`.
 */
operationId: string, 
/**
 * Increasing across every event of this process.
 */
revision: number, 
/**
 * The part in hand.
 */
step: MigrationStep, 
/**
 * The job doing this part, once it exists: the event is sent again
 * with it. Open that job to follow, pause or cancel the migration.
 */
jobId: string | null, };

/**
 * How a migration ended.
 */
export type MigrationEnd = "completed" | "completed_with_warnings" | "stopped_at_source" | "stopped_at_destination" | "no_room";

/**
 * The figures of a direct migration.
 */
export type DirectSummary = { 
/**
 * Rounds of fetch and deliver.
 */
rounds: number, 
/**
 * Messages fetched from the source by this run.
 */
fetchedMessages: number, 
/**
 * Their size.
 */
fetchedBytes: number, 
/**
 * What happened at the destination, over all rounds.
 */
delivered: RestoreCounts, 
/**
 * Message files removed from this computer after safe delivery.
 */
removedMessages: number, 
/**
 * Message files still on this computer, because they are not safely
 * delivered. The next run delivers them first.
 */
keptMessages: number, 
/**
 * Their size.
 */
keptBytes: number, 
/**
 * Free disk space when a round had no room, else `null`.
 */
freeBytes: number | null, 
/**
 * What a round needed when it had no room, else `null`.
 */
neededBytes: number | null, 
/**
 * Anything sent to the destination that the destination rule does not
 * allow. Always empty; listed so that it would be seen.
 */
violations: Array<string>, };

/**
 * What `run_migration` returns.
 */
export type MigrationOutcome = { 
/**
 * How it ended.
 */
end: MigrationEnd, 
/**
 * Why it stopped, in the engine's words, if it did not complete.
 */
reason: string | null, 
/**
 * The (last) job that read the source.
 */
backupJob: JobSummary | null, 
/**
 * The (last) job that wrote to the destination.
 */
restoreJob: JobSummary | null, 
/**
 * The archive that is kept, for a migration via an archive.
 */
archivePath: string | null, 
/**
 * The figures of a direct migration.
 */
direct: DirectSummary | null, };
