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
export type ErrorCode = "settingsUnreadable" | "settingsNotSaved" | "updatesTurnedOff" | "updateCheckFailed" | "alreadyUpToDate" | "updateInstallFailed" | "updateNeedsPackageManager" | "notAnInstalledRelease" | "jobDidNotPause" | "invalidRequest" | "browserNotOpened" | "databaseFailed" | "accountNotFound" | "invalidAccount" | "acknowledgementRequired" | "credentialStoreUnavailable" | "credentialStoreFailed" | "accountInUse" | "certificateChanged" | "unexpected";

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
