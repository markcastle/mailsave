//! `mailsave accounts ...`: add, list, test, edit, remove, pin, diagnose.
//!
//! Every function here turns what was typed into one call on the engine's
//! account or connection use cases and turns the answer into a [`Reply`].
//! The rules (what makes an account valid, what a connection test does,
//! when a certificate may be pinned) are the engine's; the desktop app
//! gets the same answers from the same calls.

use mailsave_core::accounts::{
    Account, AccountService, AccountServiceError, AccountSummary, AccountWarning, AuthMode, NewAccount, SecretStorage,
};
use mailsave_core::clock::{Clock, SystemClock, Timestamp};
use mailsave_core::connection::FailureReport;
use mailsave_core::credentials::Secret;
use mailsave_core::ids::AccountId;
use mailsave_core::security::{
    CertificateCheck, Exposure, LegacyTlsAcknowledgement, PlaintextAcknowledgement, SecurityProfile, Sha256Fingerprint,
    TlsWrapping,
};

use crate::World;
use crate::app::{HOW_TO_GIVE_A_PASSWORD, Storage};
use crate::cli::{AddArgs, AuthChoice, ConnectArgs, ConnectionChoice, EditArgs, PinArgs, SecurityArgs, SecurityChoice};
use crate::exit::Exit;
use crate::output::{Output, Reply};
use crate::render;

/// The security profile the options ask for.
///
/// `current` is the profile of the account being edited, or `None` for a
/// new account. Options that were not given keep what the account has. A
/// weak profile is only built when its acknowledgement flag was given, or
/// when the account already has that profile (the person agreed when they
/// chose it).
///
/// # Errors
///
/// A reply that says what is exposed and which flag accepts it, or which
/// options do not go together.
fn profile_from(
    args: &SecurityArgs,
    current: Option<&SecurityProfile>,
    now: Timestamp,
) -> Result<SecurityProfile, Reply> {
    let (current_wrapping, current_check) = match current {
        Some(SecurityProfile::Strict { wrapping }) => (Some(*wrapping), None),
        Some(SecurityProfile::Pinned { wrapping, fingerprint }) => {
            (Some(*wrapping), Some(CertificateCheck::Pinned(*fingerprint)))
        }
        Some(SecurityProfile::LegacyTls {
            wrapping, certificate, ..
        }) => (Some(*wrapping), Some(*certificate)),
        Some(SecurityProfile::Plaintext { .. }) | None => (None, None),
    };
    let wrapping = match args.connection {
        Some(ConnectionChoice::ImplicitTls) => TlsWrapping::Implicit,
        Some(ConnectionChoice::Starttls) => TlsWrapping::StartTls,
        None => current_wrapping.unwrap_or(TlsWrapping::Implicit),
    };
    let choice = args.security.unwrap_or(match current {
        Some(SecurityProfile::LegacyTls { .. }) => SecurityChoice::LegacyTls,
        Some(SecurityProfile::Plaintext { .. }) => SecurityChoice::Plaintext,
        Some(SecurityProfile::Strict { .. } | SecurityProfile::Pinned { .. }) | None => SecurityChoice::Strict,
    });
    let misplaced = |flag: &str, profile: &str| {
        Reply::failed(format!(
            "{flag} only goes with --security {profile}. Nothing was changed."
        ))
    };
    if args.accept_legacy_tls_risk && choice != SecurityChoice::LegacyTls {
        return Err(misplaced("--accept-legacy-tls-risk", "legacy-tls"));
    }
    if args.accept_plaintext_risk && choice != SecurityChoice::Plaintext {
        return Err(misplaced("--accept-plaintext-risk", "plaintext"));
    }
    let not_accepted = |name: &str, exposure: Exposure, flag: &str| {
        Reply::needs_attention(format!(
            "The {name} security profile was not chosen, because it needs your agreement first. {} \
             To choose it anyway, add {flag}. Nothing was changed.",
            exposure.statement()
        ))
    };
    match choice {
        SecurityChoice::Strict => Ok(match (args.security, current_check) {
            // Editing something else on a pinned account keeps the pin.
            (None, Some(CertificateCheck::Pinned(fingerprint))) => SecurityProfile::Pinned { wrapping, fingerprint },
            _ => SecurityProfile::Strict { wrapping },
        }),
        SecurityChoice::LegacyTls => {
            let acknowledgement = match current {
                Some(SecurityProfile::LegacyTls { acknowledgement, .. }) => *acknowledgement,
                _ if args.accept_legacy_tls_risk => LegacyTlsAcknowledgement::given_by_user(now),
                _ => {
                    return Err(not_accepted(
                        "Legacy TLS",
                        Exposure::ObsoleteEncryption,
                        "--accept-legacy-tls-risk",
                    ));
                }
            };
            Ok(SecurityProfile::LegacyTls {
                wrapping,
                certificate: current_check.unwrap_or(CertificateCheck::TrustStore),
                acknowledgement,
            })
        }
        SecurityChoice::Plaintext => {
            if args.connection.is_some() {
                return Err(Reply::failed(
                    "--connection does not go with --security plaintext, which has no encryption to start. \
                     Nothing was changed.",
                ));
            }
            let acknowledgement = match current {
                Some(SecurityProfile::Plaintext { acknowledgement }) => *acknowledgement,
                _ if args.accept_plaintext_risk => PlaintextAcknowledgement::given_by_user(now),
                _ => {
                    return Err(not_accepted(
                        "Plaintext",
                        Exposure::NoEncryption,
                        "--accept-plaintext-risk",
                    ));
                }
            };
            Ok(SecurityProfile::Plaintext { acknowledgement })
        }
    }
}

/// A sentence for an account service error, with the exit code that fits:
/// a name that matches nothing or several accounts needs the person.
fn service_error(error: &AccountServiceError) -> Reply {
    let exit = match error {
        AccountServiceError::AmbiguousAccount { .. } | AccountServiceError::JobsRunning { .. } => Exit::NeedsAttention,
        _ => Exit::Failed,
    };
    Reply::new(exit, sentence(&error.to_string()))
}

/// Starts with a capital letter and ends with a full stop.
fn sentence(text: &str) -> String {
    let mut characters = text.chars();
    let mut out: String = match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    };
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

fn warning_lines(warnings: &[AccountWarning]) -> Vec<String> {
    warnings.iter().map(|warning| sentence(&warning.to_string())).collect()
}

fn describe(summary: &AccountSummary) -> String {
    format!(
        "\"{}\" ({}:{}) {}",
        summary.display_name,
        summary.host,
        summary.port,
        render::badge(summary.security_profile)
    )
}

/// Adds the warning about a weak profile, when the account has one.
fn with_exposure(mut text: String, profile: &SecurityProfile) -> String {
    if let Some(exposure) = profile.exposure() {
        text.push_str(&format!("\nWarning: {}", exposure.statement()));
    }
    text
}

/// Finishes a command that saved an account: the sentence, any warnings,
/// and the account in the JSON object.
fn saved(verb: &str, summary: &AccountSummary, profile: &SecurityProfile, warnings: Vec<String>) -> Reply {
    let mut text = with_exposure(format!("{verb} {}.", describe(summary)), profile);
    for warning in &warnings {
        text.push_str(&format!("\nWarning: {warning}"));
    }
    let exit = if warnings.is_empty() {
        Exit::Success
    } else {
        Exit::Warnings
    };
    Reply::new(exit, text)
        .with("account", summary)
        .with("warnings", warnings)
}

/// `mailsave accounts add`.
pub fn add(world: &World<'_>, storage: &Storage, args: &AddArgs) -> Reply {
    let security = match profile_from(&args.security, None, SystemClock.now()) {
        Ok(security) => security,
        Err(reply) => return reply,
    };
    let microsoft = args.auth == AuthChoice::Microsoft;
    if !microsoft && (args.tenant_id.is_some() || args.client_id.is_some()) {
        return Reply::failed("--tenant-id and --client-id only go with --auth microsoft. Nothing was saved.");
    }
    if microsoft && args.password_stdin {
        return Reply::failed(
            "--password-stdin does not go with --auth microsoft: a Microsoft account has no password for MailSave \
             to keep. Nothing was saved.",
        );
    }
    // The password, unless none is to be kept or the account has none.
    let secret = if microsoft || args.do_not_save_password {
        None
    } else {
        let typed = if args.password_stdin {
            world.terminal.read_stdin_line()
        } else if world.terminal.interactive() {
            world
                .terminal
                .ask_password(&format!("Password for {}: ", args.username))
        } else {
            return Reply::needs_attention(format!(
                "No password was given, so nothing was saved. {HOW_TO_GIVE_A_PASSWORD} \
                 With --do-not-save-password MailSave asks each time it connects instead."
            ));
        };
        match typed {
            Ok(password) if !password.is_empty() => Some(Secret::new(password)),
            _ => return Reply::failed("The password was empty or could not be read. Nothing was saved."),
        }
    };
    let new = |storage_choice| NewAccount {
        id: AccountId::new_random(),
        display_name: args.name.clone(),
        email_label: args.email.clone(),
        host: args.host.clone(),
        port: args.port,
        security,
        username: args.username.clone(),
        auth: if microsoft {
            AuthMode::MicrosoftOAuth {
                tenant_id: args.tenant_id.clone(),
                client_id: args.client_id.clone(),
            }
        } else {
            AuthMode::Password
        },
        secret: storage_choice,
    };
    storage.with_accounts(world, |accounts| {
        let mut warnings = Vec::new();
        let first = if args.do_not_save_password {
            accounts.create(new(SecretStorage::SessionOnly), None)
        } else {
            accounts.create(new(SecretStorage::CredentialStore), secret)
        };
        let result = match first {
            // The system store cannot keep the password. A one-shot
            // program has no session to keep it for, so the account is
            // saved without it and the person is told why they will be
            // asked each time.
            Err(AccountServiceError::Credentials(error)) if error.offers_session_only() => {
                warnings.push(format!(
                    "The password was not saved: {}. MailSave will ask for it each time it connects to this account.",
                    sentence(&error.to_string()).trim_end_matches('.')
                ));
                accounts.create(new(SecretStorage::SessionOnly), None)
            }
            other => other,
        };
        match result {
            Ok(created) => {
                warnings.extend(warning_lines(&created.warnings));
                if microsoft {
                    warnings.push(
                        "This version cannot sign in with Microsoft yet, so this account cannot connect until a \
                         later version."
                            .to_owned(),
                    );
                }
                saved("Added", &created.account, &security, warnings)
            }
            Err(error) => service_error(&error),
        }
    })
}

/// `mailsave accounts list`.
pub fn list(world: &World<'_>, storage: &Storage) -> Reply {
    storage.with_accounts(world, |accounts| match accounts.list() {
        Ok(summaries) => {
            let text = if summaries.is_empty() {
                "No accounts are saved yet. Add one with: mailsave accounts add".to_owned()
            } else {
                summaries.iter().map(render::account).collect::<Vec<_>>().join("\n\n")
            };
            Reply::new(Exit::Success, text).with("accounts", summaries)
        }
        Err(error) => service_error(&error),
    })
}

/// Finds the account that was named, or the reply that says why not.
fn find(accounts: &AccountService<'_>, reference: &str) -> Result<Account, Reply> {
    accounts.find(reference).map_err(|error| service_error(&error))
}

/// `mailsave accounts edit`.
pub fn edit(world: &World<'_>, storage: &Storage, args: &EditArgs) -> Reply {
    storage.with_accounts(world, |accounts| {
        let account = match find(&accounts, &args.account) {
            Ok(account) => account,
            Err(reply) => return reply,
        };
        let security = match profile_from(&args.security, Some(account.security()), SystemClock.now()) {
            Ok(security) => security,
            Err(reply) => return reply,
        };
        let changes = NewAccount {
            id: account.id(),
            display_name: args.name.clone().unwrap_or_else(|| account.display_name().to_owned()),
            email_label: account.email_label().map(str::to_owned),
            host: args.host.clone().unwrap_or_else(|| account.host().to_string()),
            port: Some(args.port.unwrap_or_else(|| account.port())),
            security,
            username: args.username.clone().unwrap_or_else(|| account.username().to_owned()),
            auth: account.auth().clone(),
            secret: account.secret(),
        };
        match accounts.edit(changes, None) {
            Ok(changed) => saved("Changed", &changed.account, &security, warning_lines(&changed.warnings)),
            Err(error) => service_error(&error),
        }
    })
}

/// `mailsave accounts remove`.
pub fn remove(world: &World<'_>, storage: &Storage, reference: &str) -> Reply {
    storage.with_accounts(world, |accounts| {
        let account = match find(&accounts, reference) {
            Ok(account) => account,
            Err(reply) => return reply,
        };
        match accounts.remove(account.id()) {
            Ok(removed) => {
                let warnings = warning_lines(&removed.warnings);
                let mut text = format!(
                    "Removed \"{}\" and its saved password. Archives, mail on servers and reports were not touched.",
                    account.display_name()
                );
                for warning in &warnings {
                    text.push_str(&format!("\nWarning: {warning}"));
                }
                let exit = if warnings.is_empty() {
                    Exit::Success
                } else {
                    Exit::Warnings
                };
                Reply::new(exit, text)
                    .with("removed", account.id().to_string())
                    .with("warnings", warnings)
            }
            Err(error) => service_error(&error),
        }
    })
}

/// The exit code for a connection that stopped: 3 when only the person can
/// get it further (a security profile to choose, a certificate to review,
/// a password to enter), 2 otherwise.
pub fn exit_for(failure: &FailureReport) -> Exit {
    if failure.suggestion.is_some() || failure.code == "secret_unavailable" {
        Exit::NeedsAttention
    } else {
        Exit::Failed
    }
}

/// A failure as text, with how to give a password when that is what is
/// missing.
pub fn failure_text(failure: &FailureReport) -> String {
    let mut text = render::failure(failure);
    if failure.code == "secret_unavailable" {
        text.push_str(&format!("\n{HOW_TO_GIVE_A_PASSWORD}"));
    }
    text
}

/// Resolves the account a connection command names. The lookup needs the
/// account service only for a moment, before any connection is made.
pub fn resolve(world: &World<'_>, storage: &Storage, reference: &str) -> Result<Account, Reply> {
    storage.with_accounts(world, |accounts| find(&accounts, reference))
}

/// `mailsave accounts test`.
pub fn test(world: &World<'_>, storage: &Storage, args: &ConnectArgs, output: &mut Output<'_>) -> Reply {
    let account = match resolve(world, storage, &args.account) {
        Ok(account) => account,
        Err(reply) => return reply,
    };
    let tested = storage.with_connections(world, args.password_stdin, async |service| {
        service.test_connection(account.id()).await
    });
    let report = match tested {
        Ok(Ok(report)) => report,
        Ok(Err(error)) => return service_error(&error),
        Err(message) => return Reply::failed(message),
    };
    output.progress(&render::connection_test(&report));
    let reply = match &report.failure {
        None => Reply::new(Exit::Success, "The connection test passed."),
        Some(failure) => Reply::new(
            exit_for(failure),
            format!("The connection test failed.\n{}", failure_text(failure)),
        ),
    };
    reply.with("report", &report)
}

/// `mailsave accounts pin`.
pub fn pin(world: &World<'_>, storage: &Storage, args: &PinArgs, output: &mut Output<'_>) -> Reply {
    let account = match resolve(world, storage, &args.account) {
        Ok(account) => account,
        Err(reply) => return reply,
    };
    let expected = match args.fingerprint.as_deref().map(Sha256Fingerprint::parse) {
        None => None,
        Some(Ok(fingerprint)) => Some(fingerprint),
        Some(Err(error)) => return Reply::failed(format!("--fingerprint is not usable: {error}. Nothing was pinned.")),
    };
    let inspected = storage.with_connections(world, false, async |service| {
        service.inspect_certificate(account.id()).await
    });
    let inspection = match inspected {
        Ok(Ok(inspection)) => inspection,
        Ok(Err(error)) => return service_error(&error),
        Err(message) => return Reply::failed(message),
    };
    let heading = render::heading("Certificate of", &inspection.account);
    if inspection.accepted {
        let text = match &inspection.certificate {
            Some(shown) => format!(
                "{heading}\n{}\nThis account's security profile already accepts the server's certificate, so there \
                 is nothing to pin.",
                render::certificate(shown)
            ),
            None => format!("{heading}\nThis account connects without encryption, so there is no certificate to pin."),
        };
        return Reply::new(Exit::Success, text)
            .with("pinned", false)
            .with("inspection", &inspection);
    }
    let presented = inspection
        .pinnable_fingerprint
        .as_deref()
        .and_then(|text| Sha256Fingerprint::parse(text).ok());
    let (Some(presented), Some(failure)) = (presented, &inspection.failure) else {
        // Not a certificate problem: pinning would not help.
        let text = inspection.failure.as_ref().map_or_else(
            || "The certificate could not be read. Nothing was pinned.".to_owned(),
            |failure| format!("Nothing was pinned.\n{}", failure_text(failure)),
        );
        let exit = inspection.failure.as_ref().map_or(Exit::Failed, exit_for);
        return Reply::new(exit, text)
            .with("pinned", false)
            .with("inspection", &inspection);
    };

    // Show the certificate and why it failed before anything is accepted
    // (spec SEC-4).
    let mut shown = vec![heading, failure.message.clone()];
    if let Some(certificate) = &inspection.certificate {
        shown.push(render::certificate(certificate));
    }
    if let Some(pinned) = &failure.pinned_fingerprint {
        shown.push(format!(
            "The certificate pinned for this account until now is: {pinned}"
        ));
    }
    output.progress(&shown.join("\n"));

    let not_pinned = |exit: Exit, text: String| {
        Reply::new(exit, text)
            .with("pinned", false)
            .with("inspection", &inspection)
    };
    if args.yes {
        if expected != Some(presented) {
            return not_pinned(
                Exit::Failed,
                format!(
                    "Nothing was pinned: the server presents a certificate with the fingerprint {presented}, which \
                     is not the one given with --fingerprint."
                ),
            );
        }
    } else {
        if !world.terminal.interactive() {
            return not_pinned(
                Exit::NeedsAttention,
                format!(
                    "Nothing was pinned. Check the certificate above with the server's administrator. To accept \
                     exactly this certificate, run:\n  mailsave accounts pin \"{}\" --yes --fingerprint {presented}",
                    account.display_name()
                ),
            );
        }
        if let Some(expected) = expected
            && expected != presented
        {
            return not_pinned(
                Exit::Failed,
                "Nothing was pinned: the certificate above does not have the fingerprint given with --fingerprint."
                    .to_owned(),
            );
        }
        let question = "Accept exactly this certificate for this account? MailSave will then connect only while \
                        the server presents it. Type yes to pin it: ";
        match world.terminal.ask(question) {
            Ok(answer) if answer.eq_ignore_ascii_case("yes") => {}
            _ => return not_pinned(Exit::NeedsAttention, "Nothing was pinned.".to_owned()),
        }
    }
    storage.with_accounts(world, |accounts| {
        match accounts.pin_certificate(account.id(), presented) {
            Ok(pinned) => Reply::new(
                Exit::Success,
                format!(
                    "Pinned. {} now accepts only the certificate with the SHA-256 fingerprint {presented}.",
                    describe(&pinned.account)
                ),
            )
            .with("pinned", true)
            .with("account", &pinned.account)
            .with("inspection", &inspection),
            Err(error) => service_error(&error),
        }
    })
}

/// `mailsave accounts diagnose`.
pub fn diagnose(world: &World<'_>, storage: &Storage, reference: &str, output: &mut Output<'_>) -> Reply {
    use mailsave_core::connection::ConnectionError;
    let account = match resolve(world, storage, reference) {
        Ok(account) => account,
        Err(reply) => return reply,
    };
    let notice = "This makes one connection to the server with the Legacy TLS settings (old TLS versions and \
                  ciphers) to see what it supports. No password is sent and the account is not changed.";
    output.progress(notice);
    let diagnosed = storage.with_connections(world, false, async |service| {
        service.diagnose_legacy_tls(account.id()).await
    });
    match diagnosed {
        Ok(Ok(report)) => Reply::new(Exit::Success, render::diagnosis(&report))
            .with("notice", notice)
            .with("diagnosis", &report),
        Ok(Err(ConnectionError::Failed(failure))) => {
            let failure = FailureReport::from(&failure);
            Reply::failed(format!(
                "The diagnosis could not be made.\n{}",
                render::failure(&failure)
            ))
            .with("notice", notice)
            .with("failure", &failure)
        }
        Ok(Err(ConnectionError::Account(error))) => service_error(&error),
        Err(message) => Reply::failed(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(security: Option<SecurityChoice>, connection: Option<ConnectionChoice>) -> SecurityArgs {
        SecurityArgs {
            security,
            connection,
            accept_legacy_tls_risk: false,
            accept_plaintext_risk: false,
        }
    }

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_unix_seconds(seconds).unwrap()
    }

    fn fingerprint() -> Sha256Fingerprint {
        Sha256Fingerprint::from_bytes([9; 32])
    }

    #[test]
    fn a_new_account_is_strict_with_implicit_tls_unless_told_otherwise() {
        let Ok(profile) = profile_from(&args(None, None), None, at(1)) else {
            panic!("the default profile needs no agreement");
        };
        assert_eq!(profile, SecurityProfile::default());
        let Ok(starttls) = profile_from(&args(None, Some(ConnectionChoice::Starttls)), None, at(1)) else {
            panic!("STARTTLS needs no agreement");
        };
        assert_eq!(
            starttls,
            SecurityProfile::Strict {
                wrapping: TlsWrapping::StartTls
            }
        );
    }

    #[test]
    fn weak_profiles_need_their_flag_once_and_keep_the_original_agreement_afterwards() {
        // Not accepted: a reply that names the flag and what is exposed.
        let Err(refused) = profile_from(&args(Some(SecurityChoice::LegacyTls), None), None, at(1)) else {
            panic!("Legacy TLS needs the flag");
        };
        assert_eq!(refused.exit, Exit::NeedsAttention);
        assert!(refused.text.contains("--accept-legacy-tls-risk"));
        assert!(refused.text.contains("known to be breakable"));

        // Accepted now: the agreement is dated now.
        let mut accepted = args(Some(SecurityChoice::LegacyTls), None);
        accepted.accept_legacy_tls_risk = true;
        let Ok(legacy) = profile_from(&accepted, None, at(100)) else {
            panic!("accepted");
        };
        let SecurityProfile::LegacyTls { acknowledgement, .. } = legacy else {
            panic!("a Legacy TLS profile");
        };
        assert_eq!(acknowledgement.acknowledged_at(), at(100));

        // Editing something else later keeps the profile and its first
        // agreement, without the flag.
        let Ok(kept) = profile_from(&args(None, Some(ConnectionChoice::Starttls)), Some(&legacy), at(999)) else {
            panic!("an existing Legacy TLS account stays one");
        };
        assert_eq!(
            kept,
            SecurityProfile::LegacyTls {
                wrapping: TlsWrapping::StartTls,
                certificate: CertificateCheck::TrustStore,
                acknowledgement,
            }
        );

        let mut plain = args(Some(SecurityChoice::Plaintext), None);
        plain.accept_plaintext_risk = true;
        let Ok(plaintext) = profile_from(&plain, None, at(5)) else {
            panic!("accepted");
        };
        let Ok(still) = profile_from(&args(None, None), Some(&plaintext), at(999)) else {
            panic!("an existing Plaintext account stays one");
        };
        assert_eq!(still, plaintext);
    }

    #[test]
    fn a_pin_survives_other_edits_and_legacy_tls_but_not_a_return_to_strict() {
        let pinned = SecurityProfile::Pinned {
            wrapping: TlsWrapping::Implicit,
            fingerprint: fingerprint(),
        };
        // Nothing about security was typed: the pin stays.
        let Ok(same) = profile_from(&args(None, None), Some(&pinned), at(1)) else {
            panic!("no change");
        };
        assert_eq!(same, pinned);
        // Only the connection type changes: the pin stays.
        let Ok(moved) = profile_from(&args(None, Some(ConnectionChoice::Starttls)), Some(&pinned), at(1)) else {
            panic!("no agreement needed");
        };
        assert_eq!(
            moved,
            SecurityProfile::Pinned {
                wrapping: TlsWrapping::StartTls,
                fingerprint: fingerprint()
            }
        );
        // Legacy TLS keeps the pinned certificate.
        let mut legacy = args(Some(SecurityChoice::LegacyTls), None);
        legacy.accept_legacy_tls_risk = true;
        let Ok(legacy) = profile_from(&legacy, Some(&pinned), at(1)) else {
            panic!("accepted");
        };
        assert_eq!(
            legacy.certificate_check(),
            Some(CertificateCheck::Pinned(fingerprint()))
        );
        // Asking for Strict by name forgets the pin.
        let Ok(strict) = profile_from(&args(Some(SecurityChoice::Strict), None), Some(&pinned), at(1)) else {
            panic!("no agreement needed");
        };
        assert_eq!(strict, SecurityProfile::default());
    }

    #[test]
    fn errors_become_sentences() {
        assert_eq!(sentence("the host is not valid"), "The host is not valid.");
        assert_eq!(sentence("Already fine."), "Already fine.");
        assert_eq!(sentence(""), ".");
        let ambiguous = service_error(&AccountServiceError::AmbiguousAccount {
            reference: "Twin".into(),
            count: 2,
        });
        assert_eq!(ambiguous.exit, Exit::NeedsAttention);
        let running = service_error(&AccountServiceError::JobsRunning {
            name: "Work".into(),
            count: 1,
        });
        assert_eq!(running.exit, Exit::NeedsAttention);
    }
}
