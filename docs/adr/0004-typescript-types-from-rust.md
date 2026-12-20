# ADR 0004: TypeScript types generated from Rust

- Status: Accepted
- Date: 2026-12-19
- Code: `src-tauri/src/generated_types.rs`, output `ui/src/api/generated.ts`; fixtures `src-tauri/tests/accounts_commands.rs`, output `ui/src/test/fixtures/engine.json`

## Context

Section 12 of the specification asks for the window's TypeScript types to be generated from Rust. Until M1 they were written by hand and pinned by Rust tests of the JSON shapes. M1 adds about thirty DTOs (the account summary, the connection reports, the folder reports, the requests), which is too many to keep in step by hand.

The DTOs already serialise with serde (`rename_all = "camelCase"`, internally tagged enums, `Option` as `null`), and the engine's reports use `&'static str` for stable identifiers. The generator has to follow those serde attributes rather than ask for different shapes.

## Options

| Crate | Version read | Licence | Notes |
|---|---|---|---|
| `ts-rs` | 12.0.1 | MIT | Stable release. Reads serde attributes (`serde-compat`, on by default). `TS::decl` gives one declaration with its doc comments; `Config::with_large_int("number")` writes 64-bit integers as `number`. Two small dependencies (`ts-rs-macros`, `termcolor`). |
| `specta` | 2.0.0-rc.29 | MIT | Release candidate. Rust 1.95 minimum. Built around a type registry for whole-API export, which this project does not need. |

Both were checked on crates.io; the `ts-rs` source was read in `~/.cargo/registry` (docs.rs is not reachable here).

## Decision

`ts-rs`, used only at test time:

- The engine's DTOs derive `TS` behind `mailsave-core`'s `ts` feature; the shell's DTOs derive it under `cfg(test)`. No shipped binary contains it.
- One test writes every declaration, in a fixed order, into `ui/src/api/generated.ts` and fails when the file on disk differs. `MAILSAVE_WRITE_TYPES=1` rewrites it. CI runs it in the lint job and in `cargo test --workspace`.
- `ui/src/api/types.ts` re-exports the generated types and adds only names the window needs that Rust does not send (the narrowed security profile and suggestion codes).

The same idea covers test data: the UI tests read only `ui/src/test/fixtures/engine.json` and, since M2, `ui/src/test/fixtures/backup.json` (written by `src-tauri/tests/backup_commands.rs`), which Rust tests write from the real commands against servers inside the test process, with random values (IDs, ports, fingerprints, certificate dates) replaced by fixed ones. The test fails when the file differs, and `tsc` checks every fixture against the generated types.

## Consequences

- A DTO change that is not carried into the window fails a test; `tsc` then finds every screen the change affects.
- Stable identifiers that are `&'static str` in Rust are `string` in TypeScript, not a union. The window narrows the few it switches on; turning them into Rust enums would make them unions but change the engine's report types, which is not worth it for M1.
- `u64` counts are `number`. Every one MailSave sends is far below 2^53.
- The generated file is not formatted for reading; it is not meant to be edited.
