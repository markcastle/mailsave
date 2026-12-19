//! Reports as text for people.
//!
//! The reports themselves come from the engine and are the same ones the
//! desktop app shows. This file only lays them out in lines. With `--json`
//! none of it is used: the report is printed as it is.

use mailsave_core::accounts::AccountSummary;
use mailsave_core::connection::{
    AccountRef, CertificateReport, CommandReport, ConnectionTestReport, FailureReport, FolderInventoryReport,
    FolderListReport, LegacyDiagnosisReport, QuirkCount, SecurityReport,
};

/// The badge shown next to an account: its security profile, in capitals
/// when the profile is a weak one (spec SEC-5).
pub fn badge(profile: &str) -> &'static str {
    match profile {
        "strict" => "[Strict]",
        "pinned" => "[Pinned certificate]",
        "legacy_tls" => "[LEGACY TLS: weak encryption]",
        "legacy_tls_pinned" => "[LEGACY TLS with pinned certificate: weak encryption]",
        "plaintext" => "[PLAINTEXT: not encrypted]",
        _ => "[unknown security profile]",
    }
}

/// One saved account, for `accounts list`.
pub fn account(summary: &AccountSummary) -> String {
    let transport = match summary.transport {
        "implicit_tls" => "implicit TLS",
        "starttls" => "STARTTLS",
        _ => "no encryption",
    };
    let sign_in = match (summary.auth_mode, summary.secret_storage) {
        ("microsoft_oauth", _) => "Microsoft sign-in",
        (_, "credential_store") => "password in the system credential store",
        _ => "password asked for each time",
    };
    let mut lines = vec![
        format!("{}  {}", summary.display_name, badge(summary.security_profile)),
        format!(
            "  {} at {}:{}, {transport}, {sign_in}",
            summary.username, summary.host, summary.port
        ),
    ];
    if let Some(label) = &summary.email_label {
        lines.push(format!("  Email: {label}"));
    }
    if let Some(fingerprint) = &summary.pinned_fingerprint {
        lines.push(format!("  Pinned certificate SHA-256: {fingerprint}"));
    }
    lines.push(match &summary.last_test {
        None => "  Not tested since its settings last changed".to_owned(),
        Some(test) if test.succeeded => format!("  Last test: passed, {}", test.tested_at),
        Some(test) => format!(
            "  Last test: failed at {}, {}",
            test.failed_phase.unwrap_or("an unknown step"),
            test.tested_at
        ),
    });
    lines.push(format!("  ID: {}", summary.id));
    lines.join("\n")
}

/// The heading of a report: which account, where, and with which profile.
pub fn heading(what: &str, account: &AccountRef) -> String {
    let mut text = format!(
        "{what} \"{}\" ({}, security profile: {})",
        account.name, account.server, account.security_profile_name
    );
    if let Some(exposure) = account.exposure {
        text.push_str(&format!("\nWarning: {exposure}"));
    }
    text
}

/// A certificate's details, as the pinning step shows them (spec SEC-4).
pub fn certificate(certificate: &CertificateReport) -> String {
    let key = match certificate.key_bits {
        Some(bits) => format!("{} {bits} bits", certificate.key_algorithm),
        None => certificate.key_algorithm.clone(),
    };
    let names = if certificate.names.is_empty() {
        "none".to_owned()
    } else {
        certificate.names.join(", ")
    };
    [
        format!("  Subject:      {}", certificate.subject),
        format!(
            "  Issuer:       {}{}",
            certificate.issuer,
            if certificate.self_signed { " (self-signed)" } else { "" }
        ),
        format!("  Valid from:   {}", certificate.not_before),
        format!("  Valid until:  {}", certificate.not_after),
        format!("  Names:        {names}"),
        format!("  Key:          {key}, signed with {}", certificate.signature_algorithm),
        format!("  SHA-256:      {}", certificate.sha256_fingerprint),
    ]
    .join("\n")
}

/// Why a certificate failed its check, one phrase per problem.
pub fn certificate_problem(code: &str) -> &'static str {
    match code {
        "self_signed" => "it is self-signed",
        "unknown_issuer" => "it was issued by an authority this computer does not trust",
        "expired" => "it has expired",
        "not_yet_valid" => "it is not valid yet",
        "host_name_mismatch" => "it is for a different host name",
        "obsolete_algorithm" => "it uses an obsolete signature algorithm or key size",
        "validity_too_long" => "it is valid for longer than this operating system accepts",
        _ => "it failed the certificate check",
    }
}

/// A failure: what happened, the certificate if it is about one, and what
/// the person can do.
pub fn failure(failure: &FailureReport) -> String {
    let mut lines = vec![failure.message.clone()];
    if let Some(shown) = &failure.certificate {
        lines.push("The server presented this certificate:".to_owned());
        lines.push(certificate(shown));
    }
    if let Some(pinned) = &failure.pinned_fingerprint {
        lines.push(format!("The certificate pinned for this account is: {pinned}"));
    }
    lines.push(format!("What you can do: {}", failure.remedy));
    lines.join("\n")
}

/// The security a connection used, on one line.
pub fn security(security: &SecurityReport) -> String {
    match (&security.tls_version, &security.cipher_suite) {
        (Some(version), Some(cipher)) => {
            let transport = if security.transport == "starttls" {
                "STARTTLS"
            } else {
                "implicit TLS"
            };
            let library = security.tls_library.as_deref().unwrap_or("TLS");
            format!("Security: {version} with {cipher} over {transport} ({library})")
        }
        _ => "Security: none. This connection is not encrypted.".to_owned(),
    }
}

fn quirks(quirks: &[QuirkCount]) -> Option<String> {
    if quirks.is_empty() {
        return None;
    }
    let list: Vec<String> = quirks
        .iter()
        .map(|quirk| format!("{} ({})", quirk.kind.replace('_', " "), quirk.count))
        .collect();
    Some(format!("Server oddities worked around: {}", list.join(", ")))
}

fn commands(commands: &CommandReport) -> String {
    let list: Vec<String> = commands
        .sent
        .iter()
        .map(|entry| {
            if entry.count == 1 {
                entry.command.clone()
            } else {
                format!("{} x{}", entry.command, entry.count)
            }
        })
        .collect();
    let verdict = if commands.read_only {
        "all read-only"
    } else {
        "NOT all read-only"
    };
    format!("Commands sent: {} ({verdict})", list.join(", "))
}

/// The phase table of a connection test and, when it passed, what was
/// found. The failure itself is rendered by [`failure`].
pub fn connection_test(report: &ConnectionTestReport) -> String {
    let mut lines = vec![heading("Testing", &report.account)];
    for phase in &report.phases {
        let mark = match phase.outcome {
            "passed" => "ok  ",
            "failed" => "FAIL",
            _ => "-   ",
        };
        let detail = match (&phase.detail, phase.outcome) {
            (_, "failed") => String::new(),
            (Some(detail), _) => format!(": {detail}"),
            (None, "not_reached") => " (not reached)".to_owned(),
            (None, _) => String::new(),
        };
        lines.push(format!("  {mark}  {}{detail}", phase.description));
    }
    if let Some(shown) = &report.security {
        lines.push(security(shown));
        if let Some(shown) = &shown.certificate {
            lines.push(format!("Certificate SHA-256: {}", shown.sha256_fingerprint));
        }
    }
    if !report.capabilities.is_empty() {
        lines.push(format!("Server capabilities: {}", report.capabilities.join(", ")));
    }
    if !report.sign_in_methods.is_empty() {
        lines.push(format!(
            "Sign-in methods offered: {}",
            report.sign_in_methods.join(", ")
        ));
    }
    lines.extend(quirks(&report.quirks));
    if let Some(sent) = &report.commands {
        lines.push(commands(sent));
    }
    lines.join("\n")
}

fn inventory(inventory: &FolderInventoryReport) -> String {
    match inventory.state {
        "scanned" => {
            let mut text = format!("{} messages, {} bytes", inventory.messages, inventory.announced_bytes);
            if let Some(epoch) = inventory.uid_validity {
                text.push_str(&format!(", UIDVALIDITY {epoch}"));
            }
            if inventory.undescribed > 0 {
                text.push_str(&format!(", {} listed but not described", inventory.undescribed));
            }
            if inventory.messages_without_size > 0 {
                text.push_str(&format!(", {} without a size", inventory.messages_without_size));
            }
            if let Some(odd) = quirks(&inventory.quirks) {
                text.push_str(&format!(". {odd}"));
            }
            text
        }
        "failed" => format!(
            "NOT COUNTED: {}",
            inventory.error.as_deref().unwrap_or("the server gave no reason")
        ),
        "not_selectable" => "holds only other folders".to_owned(),
        "cancelled" => "not counted: stopped".to_owned(),
        _ => "not counted: the connection was lost before it".to_owned(),
    }
}

/// The folder list, indented by depth, with roles and, when it was asked
/// for, each folder's inventory.
pub fn folders(report: &FolderListReport) -> String {
    let mut lines = vec![heading("Folders of", &report.account)];
    lines.push(security(&report.security));
    // The name column is as wide as the longest name, so the counts line up.
    let names: Vec<String> = report
        .folders
        .iter()
        .map(|folder| {
            let mut name = format!("{}{}", "  ".repeat(folder.depth), folder.display_name);
            if let Some(role) = folder.role {
                let guessed = if folder.role_source == Some("name_heuristic") {
                    ", guessed from the name"
                } else {
                    ""
                };
                name.push_str(&format!("  [{role}{guessed}]"));
            }
            name
        })
        .collect();
    let width = names.iter().map(|name| name.chars().count()).max().unwrap_or(0);
    for (folder, name) in report.folders.iter().zip(&names) {
        let mut notes = Vec::new();
        match &folder.inventory {
            Some(counted) => notes.push(inventory(counted)),
            None if !folder.selectable => notes.push("holds only other folders".to_owned()),
            None => {}
        }
        if folder.name_encoding != "modified_utf7" {
            notes.push(format!(
                "name shown approximately; its exact bytes are {}",
                folder.wire_name_hex
            ));
        }
        let padding = " ".repeat(width - name.chars().count());
        let line = if notes.is_empty() {
            format!("  {name}")
        } else {
            format!("  {name}{padding}  {}", notes.join("; "))
        };
        lines.push(line);
    }
    lines.push(match &report.totals {
        Some(totals) => format!(
            "{} folders counted: {} messages, {} bytes.",
            totals.folders_scanned, totals.messages, totals.announced_bytes
        ),
        None => format!("{} folders.", report.folders.len()),
    });
    if let Some(totals) = &report.totals {
        if totals.folders_failed > 0 {
            lines.push(format!(
                "Warning: {} folders could not be counted; see above.",
                totals.folders_failed
            ));
        }
        if totals.folders_not_scanned > 0 {
            lines.push(format!(
                "Warning: {} folders were not counted because the work stopped early.",
                totals.folders_not_scanned
            ));
        }
    }
    lines.extend(quirks(&report.quirks));
    lines.push(commands(&report.commands));
    lines.join("\n")
}

/// What the Legacy TLS diagnostic found.
pub fn diagnosis(report: &LegacyDiagnosisReport) -> String {
    let mut lines = vec![
        heading("Diagnosis of", &report.account),
        format!(
            "The server's best offer is {} with {}.",
            report.tls_version, report.cipher_suite
        ),
    ];
    lines.push(if report.needs_legacy_tls {
        "That is older than the Strict profile allows: only the Legacy TLS profile can connect to this server."
            .to_owned()
    } else {
        "That is modern enough for the Strict profile.".to_owned()
    });
    if let Some(shown) = &report.certificate {
        lines.push("The server presented this certificate:".to_owned());
        lines.push(certificate(shown));
    }
    if report.certificate_problems.is_empty() {
        lines.push("The certificate would pass the normal check.".to_owned());
    } else {
        let problems: Vec<&str> = report
            .certificate_problems
            .iter()
            .map(|code| certificate_problem(code))
            .collect();
        lines.push(format!(
            "The certificate would fail the normal check: {}. It would have to be pinned.",
            problems.join("; ")
        ));
    }
    lines.push("Nothing was changed, and no password was sent.".to_owned());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weak_profiles_have_a_loud_badge() {
        assert_eq!(badge("strict"), "[Strict]");
        assert_eq!(badge("pinned"), "[Pinned certificate]");
        assert!(badge("legacy_tls").contains("LEGACY TLS"));
        assert!(badge("legacy_tls_pinned").contains("LEGACY TLS"));
        assert!(badge("plaintext").contains("PLAINTEXT"));
        assert!(badge("something new").contains("unknown"));
    }

    #[test]
    fn every_certificate_problem_has_a_phrase() {
        for code in [
            "self_signed",
            "unknown_issuer",
            "expired",
            "not_yet_valid",
            "host_name_mismatch",
            "obsolete_algorithm",
            "validity_too_long",
            "other",
        ] {
            assert!(certificate_problem(code).starts_with("it "), "{code}");
        }
    }

    #[test]
    fn an_inventory_line_says_why_a_folder_was_not_counted() {
        let mut counted = FolderInventoryReport {
            state: "scanned",
            messages: 3,
            announced_bytes: 1234,
            messages_without_size: 1,
            undescribed: 2,
            uid_validity: Some(42),
            uid_next: Some(9),
            read_only_confirmed: Some(true),
            quirks: vec![QuirkCount {
                kind: "size_mismatch",
                count: 2,
            }],
            error: None,
        };
        let line = inventory(&counted);
        assert!(line.contains("3 messages, 1234 bytes, UIDVALIDITY 42"), "{line}");
        assert!(line.contains("2 listed but not described"), "{line}");
        assert!(line.contains("1 without a size"), "{line}");
        assert!(line.contains("size mismatch (2)"), "{line}");
        counted.state = "failed";
        assert!(inventory(&counted).contains("NOT COUNTED: the server gave no reason"));
        counted.error = Some("locked".into());
        assert!(inventory(&counted).contains("NOT COUNTED: locked"));
        counted.state = "not_selectable";
        assert_eq!(inventory(&counted), "holds only other folders");
        counted.state = "cancelled";
        assert_eq!(inventory(&counted), "not counted: stopped");
        counted.state = "not_reached";
        assert!(inventory(&counted).contains("connection was lost"));
    }

    fn account_ref() -> AccountRef {
        AccountRef {
            id: "id".into(),
            name: "Work".into(),
            server: "mail.example.com:993".into(),
            security_profile: "strict",
            security_profile_name: "Strict".into(),
            weak_security: false,
            exposure: None,
        }
    }

    fn certificate_report() -> CertificateReport {
        CertificateReport {
            subject: "CN=mail.example.com".into(),
            issuer: "CN=mail.example.com".into(),
            not_before: "2026-01-01T00:00:00Z".into(),
            not_after: "2036-01-01T00:00:00Z".into(),
            names: Vec::new(),
            signature_algorithm: "sha256WithRSAEncryption".into(),
            key_algorithm: "RSA".into(),
            key_bits: None,
            self_signed: true,
            sha256_fingerprint: "AB:CD".into(),
        }
    }

    #[test]
    fn a_folder_list_marks_guessed_roles_odd_names_and_what_was_not_counted() {
        use mailsave_core::connection::{FolderReport, InventoryTotals};
        let folder = |name: &str, depth: usize| FolderReport {
            display_name: name.into(),
            wire_name_hex: "c3a9".into(),
            name_encoding: "modified_utf7",
            delimiter: Some("/".into()),
            depth,
            attributes: Vec::new(),
            selectable: true,
            role: None,
            role_source: None,
            namespace: "personal",
            inventory: None,
        };
        let mut guessed = folder("Sent Items", 0);
        guessed.role = Some("sent");
        guessed.role_source = Some("name_heuristic");
        let mut odd = folder("Caf\u{fffd}", 1);
        odd.name_encoding = "undecodable";
        let mut parent = folder("Projects", 0);
        parent.selectable = false;
        let report = FolderListReport {
            account: account_ref(),
            security: SecurityReport {
                profile: "strict",
                transport: "starttls",
                encrypted: true,
                tls_version: Some("TLS 1.2".into()),
                cipher_suite: Some("TLS_X".into()),
                tls_library: None,
                certificate: None,
            },
            folders: vec![guessed, odd, parent],
            totals: Some(InventoryTotals {
                folders_scanned: 1,
                folders_failed: 2,
                folders_not_scanned: 3,
                messages: 7,
                announced_bytes: 70,
            }),
            complete: false,
            cancelled: false,
            quirks: vec![QuirkCount {
                kind: "folder_line_recovered",
                count: 1,
            }],
            commands: CommandReport {
                sent: Vec::new(),
                read_only: true,
                violations: Vec::new(),
            },
        };
        let text = folders(&report);
        assert!(
            text.contains("Security: TLS 1.2 with TLS_X over STARTTLS (TLS)"),
            "{text}"
        );
        assert!(text.contains("Sent Items  [sent, guessed from the name]"), "{text}");
        assert!(
            text.contains("name shown approximately; its exact bytes are c3a9"),
            "{text}"
        );
        assert!(text.contains("Projects"), "{text}");
        assert!(text.contains("holds only other folders"), "{text}");
        assert!(text.contains("1 folders counted: 7 messages, 70 bytes."), "{text}");
        assert!(text.contains("Warning: 2 folders could not be counted"), "{text}");
        assert!(
            text.contains("Warning: 3 folders were not counted because the work stopped early."),
            "{text}"
        );
        assert!(
            text.contains("Server oddities worked around: folder line recovered (1)"),
            "{text}"
        );
    }

    #[test]
    fn a_certificate_without_names_or_key_size_is_still_shown_in_full() {
        let text = certificate(&certificate_report());
        assert!(
            text.contains("Issuer:       CN=mail.example.com (self-signed)"),
            "{text}"
        );
        assert!(text.contains("Names:        none"), "{text}");
        assert!(
            text.contains("Key:          RSA, signed with sha256WithRSAEncryption"),
            "{text}"
        );
        assert!(text.contains("SHA-256:      AB:CD"), "{text}");
    }

    #[test]
    fn a_diagnosis_says_whether_strict_would_do_and_whether_the_certificate_would_pass() {
        let mut report = LegacyDiagnosisReport {
            account: account_ref(),
            tls_version: "TLS 1.2".into(),
            needs_legacy_tls: false,
            cipher_suite: "TLS_X".into(),
            certificate: None,
            certificate_problems: Vec::new(),
        };
        let modern = diagnosis(&report);
        assert!(modern.contains("modern enough for the Strict profile"), "{modern}");
        assert!(modern.contains("would pass the normal check"), "{modern}");
        report.needs_legacy_tls = true;
        report.certificate = Some(certificate_report());
        report.certificate_problems = vec!["expired", "self_signed"];
        let old = diagnosis(&report);
        assert!(old.contains("only the Legacy TLS profile can connect"), "{old}");
        assert!(old.contains("it has expired; it is self-signed"), "{old}");
        assert!(old.contains("no password was sent"), "{old}");
    }

    #[test]
    fn an_account_line_shows_a_failed_test_without_its_phase_as_unknown() {
        use mailsave_core::accounts::LastTestSummary;
        let summary = AccountSummary {
            id: "id".into(),
            display_name: "Work".into(),
            email_label: None,
            host: "mail.example.com".into(),
            port: 143,
            security_profile: "strict",
            transport: "starttls",
            weak_security: false,
            pinned_fingerprint: None,
            acknowledged_at: None,
            username: "ada".into(),
            auth_mode: "password",
            tenant_id: None,
            client_id: None,
            secret_storage: "credential_store",
            last_test: Some(LastTestSummary {
                tested_at: "2026-12-19T10:00:00Z".into(),
                succeeded: false,
                failed_phase: None,
            }),
            created_at: String::new(),
            updated_at: String::new(),
        };
        let text = account(&summary);
        assert!(
            text.contains("ada at mail.example.com:143, STARTTLS, password in the system"),
            "{text}"
        );
        assert!(text.contains("Last test: failed at an unknown step"), "{text}");
    }

    #[test]
    fn a_broken_source_rule_is_shouted() {
        let report = CommandReport {
            sent: vec![],
            read_only: false,
            violations: vec!["STORE".into()],
        };
        assert!(commands(&report).contains("NOT all read-only"));
    }
}
