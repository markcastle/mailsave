/**
 * Real engine output for the screens' tests. `fixtures/engine.json` is
 * written by the Rust test `src-tauri/tests/accounts_commands.rs`, which
 * runs every account and folder command against servers inside the test
 * process and fails when this file no longer matches what the engine
 * returns. Random values (IDs, ports, fingerprints, certificate dates) are
 * replaced by fixed ones there. Do not edit the JSON by hand; regenerate it:
 *
 *   MAILSAVE_WRITE_FIXTURES=1 cargo test -p mailsave-app --test accounts_commands
 *
 * The casts below only narrow strings to the unions the generated types
 * use; `tsc` still checks every field's shape against `api/generated.ts`.
 */
import type {
  AccountSummary,
  AppError,
  CertificateInspection,
  ConnectionTestReport,
  DiagnosisOutcome,
  FoldersOutcome,
  InventoryProgressEvent,
  ProfileOption,
  RemovedAccount,
  SavedAccount,
} from '../api'
import raw from './fixtures/engine.json'

/** `T` with every string literal union widened to `string`, as JSON imports are typed. */
type Widen<T> = T extends string
  ? string
  : T extends (infer U)[]
    ? Widen<U>[]
    : T extends object
      ? { [K in keyof T]: Widen<T[K]> }
      : T

/** Checks the JSON against `T` with its unions widened, then narrows it to `T`. */
function as<T>(value: Widen<T>): T {
  return value as T
}

export const engine = {
  profileOptions: as<ProfileOption[]>(raw.profileOptions),
  accountList: raw.accountList satisfies AccountSummary[],
  accountListMixed: raw.accountListMixed satisfies AccountSummary[],
  savedPlaintext: raw.savedPlaintext satisfies SavedAccount,
  removed: raw.removed satisfies RemovedAccount,
  pinned: raw.pinned satisfies AccountSummary,
  testPassed: raw.testPassed satisfies ConnectionTestReport,
  testPinnedPassed: raw.testPinnedPassed satisfies ConnectionTestReport,
  testAuthenticationFailed: raw.testAuthenticationFailed satisfies ConnectionTestReport,
  testPasswordMissing: raw.testPasswordMissing satisfies ConnectionTestReport,
  testCertificateRejected: raw.testCertificateRejected satisfies ConnectionTestReport,
  testCertificateChanged: raw.testCertificateChanged satisfies ConnectionTestReport,
  testTlsTooOld: raw.testTlsTooOld satisfies ConnectionTestReport,
  testTlsNotOffered: raw.testTlsNotOffered satisfies ConnectionTestReport,
  testConnectionRefused: raw.testConnectionRefused satisfies ConnectionTestReport,
  inspectionSelfSigned: raw.inspectionSelfSigned satisfies CertificateInspection,
  inspectionChanged: raw.inspectionChanged satisfies CertificateInspection,
  diagnosis: as<DiagnosisOutcome>(raw.diagnosis),
  foldersListed: as<FoldersOutcome>(raw.foldersListed),
  foldersCounted: as<FoldersOutcome>(raw.foldersCounted),
  foldersFailed: as<FoldersOutcome>(raw.foldersFailed),
  foldersTree: as<FoldersOutcome>(raw.foldersTree),
  foldersTreeCounted: as<FoldersOutcome>(raw.foldersTreeCounted),
  foldersCancelled: as<FoldersOutcome>(raw.foldersCancelled),
  progressCounting: raw.progressCounting satisfies InventoryProgressEvent,
  progressCounted: raw.progressCounted satisfies InventoryProgressEvent,
  errorAcknowledgementRequired: as<AppError>(raw.errorAcknowledgementRequired),
  errorCredentialStoreUnavailable: as<AppError>(raw.errorCredentialStoreUnavailable),
  errorCertificateChanged: as<AppError>(raw.errorCertificateChanged),
  errorInvalidAccount: as<AppError>(raw.errorInvalidAccount),
  errorAccountNotFound: as<AppError>(raw.errorAccountNotFound),
}
