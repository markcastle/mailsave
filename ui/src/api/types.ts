/**
 * The command contract between the window and the Rust shell (spec section
 * 12). The types are generated from the Rust DTOs into `generated.ts` by a
 * Rust test, which fails when the two drift apart; this file re-exports
 * them and adds the few names the window uses that Rust does not send.
 */
export type * from './generated'

import type { AppError } from './generated'

/** The error shape as it arrives over IPC. */
export type AppErrorShape = AppError

/**
 * The stable security profile identifiers an `AccountSummary` or a report
 * carries (`SecurityProfileKind::as_str` in Rust). Rust sends them as plain
 * strings; the window narrows them to switch on.
 */
export type SecurityProfileId = 'strict' | 'pinned' | 'legacy_tls' | 'legacy_tls_pinned' | 'plaintext'

/** The suggestion codes of `FailureReport.suggestion` (`suggestion_code` in Rust). */
export type SuggestionCode = 'legacy_tls' | 'pin_certificate' | 'review_changed_certificate' | 'plaintext' | 'local_tls_bridge'
