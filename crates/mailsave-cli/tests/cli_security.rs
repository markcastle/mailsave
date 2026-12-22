//! The `mailsave` program end to end against servers with good, bad, old
//! and no encryption, started inside this test process on 127.0.0.1.
//!
//! These are the security acceptance tests at the command-line layer:
//!
//! - A25: a TLS 1.0 server fails under Strict with a message naming Legacy
//!   TLS, in one connection; after opting in it works and the report
//!   records the profile.
//! - A26: an unencrypted server is refused until Plaintext is chosen and
//!   acknowledged; then it works, with the badge and the report entry.
//! - A27: a self-signed certificate fails, is shown, is pinned, works; a
//!   different certificate later stops the connection again.
//! - A17: a canary password is in no output and in no file of the data
//!   folder. A22: only read-only commands are sent. A29 (the part that
//!   exists): exit codes and JSON shape.
//!
//! The program trusts only what the operating system trusts, so the test
//! servers' certificates are untrusted here, as a self-managed server's
//! would be.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;
#[path = "../../mailsave-core/tests/tls_support/mod.rs"]
mod tls_support;

use std::sync::OnceLock;

use support::{Mailsave, assert_read_only, commands_sent};
use tls_support::{Prelude, ServerTls, TestServer, modern, pki};

const CANARY: &str = "canary-Pa55w0rd-cli-5f20aa";

/// The runtime the test servers live on, shared by every test.
fn servers() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
    })
}

fn start(prelude: Prelude, tls: ServerTls) -> TestServer {
    servers().block_on(TestServer::start(prelude, tls))
}

/// Adds an account for `server` whose password is never saved.
fn add(mailsave: &Mailsave, name: &str, server: &TestServer, extra: &[&str]) {
    let port = server.addr.port().to_string();
    let mut args = vec![
        "accounts",
        "add",
        "--name",
        name,
        "--host",
        "127.0.0.1",
        "--port",
        &port,
        "--username",
        "ada",
        "--do-not-save-password",
    ];
    args.extend_from_slice(extra);
    let run = mailsave.run(&args);
    assert_eq!(run.code, 0, "{run:?}");
}

fn profile_of(mailsave: &Mailsave, name: &str) -> String {
    let listed = mailsave.run(&["--json", "accounts", "list"]).json();
    let account = listed["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|account| account["displayName"] == name)
        .unwrap_or_else(|| panic!("no account {name} in {listed}"));
    account["securityProfile"].as_str().unwrap().to_owned()
}

#[test]
fn a27_a_self_signed_certificate_fails_is_shown_is_pinned_and_a_swap_stops_the_connection() {
    let mailsave = Mailsave::new();
    let server = start(Prelude::Implicit, modern(&pki().self_signed));
    let fingerprint = pki().self_signed.fingerprint().to_string();
    add(&mailsave, "Home server", &server, &[]);

    // The connection fails, the certificate's details are shown, and the
    // remedy is to pin. Nothing was sent to the server.
    let failed = mailsave.run_with_password(&["accounts", "test", "Home server"], CANARY);
    assert_eq!(failed.code, 3, "a certificate to review needs the person: {failed:?}");
    assert!(failed.stdout.contains("FAIL  securing the connection"), "{failed:?}");
    assert!(failed.stderr.contains("it is self-signed"), "{failed:?}");
    assert!(failed.stderr.contains("Subject:"), "{failed:?}");
    assert!(failed.stderr.contains("Valid until:"), "{failed:?}");
    assert!(failed.stderr.contains(&fingerprint), "{failed:?}");
    assert!(failed.stderr.contains("you can pin it"), "{failed:?}");
    let report = mailsave
        .run_with_password(&["--json", "accounts", "test", "Home server"], CANARY)
        .json();
    assert_eq!(report["status"], "needs_attention");
    let failure = &report["report"]["failure"];
    assert_eq!(failure["phase"], "tls");
    assert_eq!(failure["code"], "certificate_rejected");
    assert_eq!(failure["suggestion"]["code"], "pin_certificate");
    assert_eq!(failure["certificate"]["sha256Fingerprint"], fingerprint.as_str());
    assert_eq!(failure["certificate"]["selfSigned"], true);
    assert!(
        failure["certificateProblems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|problem| problem == "self_signed")
    );
    assert_eq!(report["report"]["account"]["securityProfile"], "strict");
    assert!(server.commands().is_empty(), "no IMAP command reached the server");

    // Without a person at the keyboard, pinning shows the certificate and
    // says how to accept it; it pins nothing.
    let shown = mailsave.run(&["accounts", "pin", "Home server"]);
    assert_eq!(shown.code, 3, "{shown:?}");
    assert!(shown.stdout.contains("SHA-256:"), "{shown:?}");
    assert!(shown.stderr.contains("Nothing was pinned"), "{shown:?}");
    assert!(
        shown.stderr.contains(&format!("--yes --fingerprint {fingerprint}")),
        "{shown:?}"
    );
    assert_eq!(profile_of(&mailsave, "Home server"), "strict");

    // A script can only accept the certificate it expects.
    let wrong = "00".repeat(32);
    let refused = mailsave.run(&["accounts", "pin", "Home server", "--yes", "--fingerprint", &wrong]);
    assert_eq!(refused.code, 2, "{refused:?}");
    assert!(refused.stderr.contains("Nothing was pinned"), "{refused:?}");
    assert_eq!(profile_of(&mailsave, "Home server"), "strict");
    let garbled = mailsave.run(&["accounts", "pin", "Home server", "--yes", "--fingerprint", "xyz"]);
    assert_eq!(garbled.code, 2, "{garbled:?}");
    let alone = mailsave.run(&["accounts", "pin", "Home server", "--yes"]);
    assert_eq!(alone.code, 2, "--yes needs --fingerprint: {alone:?}");

    // Accepted: the account is pinned, says so, and now works.
    let pinned = mailsave.run(&[
        "--json",
        "accounts",
        "pin",
        "Home server",
        "--yes",
        "--fingerprint",
        &fingerprint,
    ]);
    assert_eq!(pinned.code, 0, "{pinned:?}");
    let pinned = pinned.json();
    assert_eq!(pinned["pinned"], true);
    assert_eq!(pinned["account"]["securityProfile"], "pinned");
    assert_eq!(pinned["account"]["pinnedFingerprint"], fingerprint.as_str());
    let listed = mailsave.run(&["accounts", "list"]);
    assert!(
        listed.stdout.contains("Home server  [Pinned certificate]"),
        "{listed:?}"
    );
    assert!(listed.stdout.contains(&fingerprint), "{listed:?}");

    let passed = mailsave.run_with_password(&["--json", "accounts", "test", "Home server"], CANARY);
    assert_eq!(passed.code, 0, "{passed:?}");
    let report = passed.json();
    assert_eq!(report["status"], "ok");
    assert_eq!(report["report"]["succeeded"], true);
    assert_eq!(report["report"]["security"]["profile"], "pinned");
    assert_eq!(report["report"]["security"]["tlsVersion"], "TLS 1.3");
    assert_eq!(
        report["report"]["security"]["certificate"]["sha256Fingerprint"],
        fingerprint.as_str()
    );
    assert_read_only(&report["report"]);
    // Pinning again finds nothing to do.
    let again = mailsave.run(&["accounts", "pin", "Home server"]);
    assert_eq!(again.code, 0, "{again:?}");
    assert!(again.stdout.contains("nothing to pin"), "{again:?}");

    // The certificate changes: here the account is pointed at a second
    // server that presents another certificate, which is what a swapped
    // certificate looks like from the account's side. The pin stays.
    let other = start(Prelude::Implicit, modern(&pki().renewed));
    let other_port = other.addr.port().to_string();
    let moved = mailsave.run(&["accounts", "edit", "Home server", "--port", &other_port]);
    assert_eq!(moved.code, 0, "{moved:?}");
    assert_eq!(profile_of(&mailsave, "Home server"), "pinned");

    let stopped = mailsave.run_with_password(&["--json", "accounts", "test", "Home server"], CANARY);
    assert_eq!(stopped.code, 3, "{stopped:?}");
    assert!(stopped.stderr.contains("not the one you accepted"), "{stopped:?}");
    let report = stopped.json();
    let failure = &report["report"]["failure"];
    assert_eq!(failure["code"], "certificate_changed");
    assert_eq!(failure["suggestion"]["code"], "review_changed_certificate");
    assert_eq!(failure["pinnedFingerprint"], fingerprint.as_str());
    assert_eq!(
        failure["certificate"]["sha256Fingerprint"],
        pki().renewed.fingerprint().to_string().as_str()
    );
    assert!(
        other.commands().is_empty(),
        "nothing was sent to the server with the other certificate"
    );
    assert_eq!(other.connections(), 1, "one connection, no retry");

    // The folder list stops the same way, with the same exit code.
    let folders = mailsave.run_with_password(&["--json", "folders", "Home server"], CANARY);
    assert_eq!(folders.code, 3, "{folders:?}");
    assert_eq!(folders.json()["failure"]["code"], "certificate_changed");

    // The person reviews the new certificate and accepts it.
    let renewed = pki().renewed.fingerprint().to_string();
    let review = mailsave.run(&["accounts", "pin", "Home server"]);
    assert_eq!(review.code, 3, "{review:?}");
    assert!(
        review.stdout.contains("pinned for this account until now"),
        "{review:?}"
    );
    let accepted = mailsave.run(&["accounts", "pin", "Home server", "--yes", "--fingerprint", &renewed]);
    assert_eq!(accepted.code, 0, "{accepted:?}");
    let passed = mailsave.run_with_password(&["accounts", "test", "Home server"], CANARY);
    assert_eq!(passed.code, 0, "{passed:?}");
    assert!(passed.stdout.contains("The connection test passed."), "{passed:?}");

    mailsave.assert_canary_nowhere(CANARY);
}

#[test]
fn a26_an_unencrypted_server_is_refused_until_plaintext_is_chosen_and_acknowledged() {
    let mailsave = Mailsave::new();
    let server = start(Prelude::Plain, ServerTls::None);
    let port = server.addr.port().to_string();

    // Choosing Plaintext without the acknowledgement saves nothing and
    // says what would be exposed.
    let refused = mailsave.run(&[
        "accounts",
        "add",
        "--name",
        "Old box",
        "--host",
        "127.0.0.1",
        "--port",
        &port,
        "--username",
        "ada",
        "--security",
        "plaintext",
        "--do-not-save-password",
    ]);
    assert_eq!(refused.code, 3, "{refused:?}");
    assert!(refused.stderr.contains("is not encrypted"), "{refused:?}");
    assert!(
        refused
            .stderr
            .contains("Your password and all of your mail cross the network"),
        "{refused:?}"
    );
    assert!(refused.stderr.contains("--accept-plaintext-risk"), "{refused:?}");
    let listed = mailsave.run(&["--json", "accounts", "list"]).json();
    assert_eq!(listed["accounts"], serde_json::json!([]));

    // Under the default profile the server is refused, and the report
    // names Plaintext as the only profile that would work. No password
    // and no IMAP command are sent in the clear.
    add(&mailsave, "Old box", &server, &[]);
    let strict = mailsave.run_with_password(&["--json", "accounts", "test", "Old box"], CANARY);
    assert_eq!(strict.code, 3, "{strict:?}");
    let report = strict.json();
    assert_eq!(report["report"]["failure"]["phase"], "tls");
    assert_eq!(report["report"]["failure"]["code"], "not_tls");
    assert_eq!(report["report"]["failure"]["suggestion"]["code"], "plaintext");
    assert_eq!(report["report"]["account"]["securityProfile"], "strict");
    servers().block_on(server.settled_after(1));
    assert!(server.commands().is_empty(), "nothing was sent without encryption");
    // All the server did receive is the opening of the TLS handshake that
    // nobody answered. The password is not in it.
    let handshakes = server.stray_handshakes();
    assert_eq!(handshakes.len(), 1, "one attempt, and it asked for encryption");
    assert!(
        !handshakes[0]
            .windows(CANARY.len())
            .any(|sent| sent == CANARY.as_bytes()),
        "the password never crossed the network"
    );
    assert_eq!(
        profile_of(&mailsave, "Old box"),
        "strict",
        "the profile is never switched automatically"
    );

    // The person chooses Plaintext: refused without the acknowledgement,
    // accepted with it.
    let unacknowledged = mailsave.run(&["accounts", "edit", "Old box", "--security", "plaintext"]);
    assert_eq!(unacknowledged.code, 3, "{unacknowledged:?}");
    assert_eq!(profile_of(&mailsave, "Old box"), "strict");
    let chosen = mailsave.run(&[
        "accounts",
        "edit",
        "Old box",
        "--security",
        "plaintext",
        "--accept-plaintext-risk",
    ]);
    assert_eq!(chosen.code, 0, "{chosen:?}");
    assert!(chosen.stdout.contains("[PLAINTEXT: not encrypted]"), "{chosen:?}");
    assert!(
        chosen.stdout.contains("Warning: This connection is not encrypted."),
        "{chosen:?}"
    );

    // Now it works. The badge is in the list and the profile is in the report.
    let listed = mailsave.run(&["accounts", "list"]);
    assert!(
        listed.stdout.contains("Old box  [PLAINTEXT: not encrypted]"),
        "{listed:?}"
    );
    let passed = mailsave.run_with_password(&["accounts", "test", "Old box"], CANARY);
    assert_eq!(passed.code, 0, "{passed:?}");
    assert!(passed.stdout.contains("security profile: Plaintext"), "{passed:?}");
    assert!(
        passed.stdout.contains("Warning: This connection is not encrypted."),
        "{passed:?}"
    );
    assert!(passed.stdout.contains("Security: none."), "{passed:?}");
    let report = mailsave
        .run_with_password(&["--json", "accounts", "test", "Old box"], CANARY)
        .json();
    assert_eq!(report["report"]["succeeded"], true);
    assert_eq!(report["report"]["account"]["securityProfile"], "plaintext");
    assert_eq!(report["report"]["account"]["weakSecurity"], true);
    assert_eq!(report["report"]["security"]["profile"], "plaintext");
    assert_eq!(report["report"]["security"]["encrypted"], false);
    assert_read_only(&report["report"]);

    // The folder list and the inventory record the profile too.
    let folders = mailsave.run_with_password(&["--json", "folders", "Old box", "--inventory"], CANARY);
    assert_eq!(folders.code, 0, "{folders:?}");
    let report = folders.json();
    assert_eq!(report["report"]["account"]["securityProfile"], "plaintext");
    assert_eq!(report["report"]["folders"][0]["displayName"], "INBOX");
    assert_eq!(report["report"]["folders"][0]["wireNameHex"], "494e424f58");
    assert_eq!(report["report"]["folders"][0]["inventory"]["state"], "scanned");
    assert_eq!(report["report"]["folders"][0]["inventory"]["readOnlyConfirmed"], true);
    assert_eq!(report["report"]["complete"], true);
    assert_read_only(&report["report"]);
    assert!(commands_sent(&report["report"]).contains(&"EXAMINE".to_owned()));

    // A22 from the server's side: what actually arrived was read-only.
    for command in server.commands() {
        let verb = command.split(' ').next().unwrap().to_ascii_uppercase();
        assert!(
            ["CAPABILITY", "LOGIN", "LIST", "EXAMINE", "LOGOUT", "NAMESPACE", "UID"].contains(&verb.as_str()),
            "the server received {verb}"
        );
        assert!(!command.to_ascii_uppercase().contains("STORE"), "{command}");
    }

    // The wrong options are explained, and change nothing.
    for (args, needle) in [
        (
            &["accounts", "edit", "Old box", "--connection", "starttls"][..],
            "--connection does not go with",
        ),
        (
            &["accounts", "edit", "Old box", "--accept-legacy-tls-risk"],
            "only goes with --security legacy-tls",
        ),
        (
            &[
                "accounts",
                "edit",
                "Old box",
                "--security",
                "strict",
                "--accept-plaintext-risk",
            ],
            "only goes with --security plaintext",
        ),
    ] {
        let run = mailsave.run(args);
        assert_eq!(run.code, 2, "{run:?}");
        assert!(run.stderr.contains(needle), "{run:?}");
    }
    // A plaintext account has no certificate to pin.
    let nothing = mailsave.run(&["accounts", "pin", "Old box"]);
    assert_eq!(nothing.code, 0, "{nothing:?}");
    assert!(nothing.stdout.contains("no certificate to pin"), "{nothing:?}");

    mailsave.assert_canary_nowhere(CANARY);
}

#[test]
fn a_wrong_password_an_unknown_account_and_a_dead_port_each_have_their_exit_code() {
    let mailsave = Mailsave::new();
    let server = start(Prelude::Plain, ServerTls::None);
    add(
        &mailsave,
        "Plain",
        &server,
        &["--security", "plaintext", "--accept-plaintext-risk"],
    );

    // The test server rejects any password containing "wrong".
    let rejected = mailsave.run_with_password(&["--json", "accounts", "test", "Plain"], "wrong-canary-71");
    assert_eq!(rejected.code, 2, "{rejected:?}");
    let report = rejected.json();
    assert_eq!(report["status"], "failed");
    assert_eq!(report["report"]["failure"]["phase"], "authentication");
    assert_eq!(report["report"]["failure"]["code"], "authentication_failed");
    assert!(report["error"].as_str().unwrap().contains("signing in"));
    let phases: Vec<&str> = report["report"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|phase| phase["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(
        phases,
        [
            "passed",
            "passed",
            "passed",
            "passed",
            "passed",
            "failed",
            "not_reached"
        ]
    );
    // The result is remembered on the account.
    let listed = mailsave.run(&["--json", "accounts", "list"]).json();
    assert_eq!(listed["accounts"][0]["lastTest"]["succeeded"], false);
    assert_eq!(listed["accounts"][0]["lastTest"]["failedPhase"], "authentication");
    let listed = mailsave.run(&["accounts", "list"]);
    assert!(
        listed.stdout.contains("Last test: failed at authentication"),
        "{listed:?}"
    );

    // No password at all, and nobody to ask: the person is needed.
    let unasked = mailsave.run(&["accounts", "test", "Plain"]);
    assert_eq!(unasked.code, 3, "{unasked:?}");
    assert!(unasked.stderr.contains("--password-stdin"), "{unasked:?}");
    let empty = mailsave.run_with_stdin(&["accounts", "test", "Plain", "--password-stdin"], "\n");
    assert_eq!(empty.code, 3, "{empty:?}");

    // Unknown names.
    for args in [
        &["accounts", "test", "Nobody"][..],
        &["folders", "Nobody"],
        &["accounts", "remove", "Nobody"],
        &["accounts", "edit", "Nobody", "--name", "x"],
        &["accounts", "pin", "Nobody"],
        &["accounts", "diagnose", "Nobody"],
    ] {
        let run = mailsave.run(args);
        assert_eq!(run.code, 2, "{run:?}");
        assert!(run.stderr.contains("There is no account called \"Nobody\""), "{run:?}");
        assert!(run.stdout.is_empty(), "{run:?}");
    }

    // A port nothing listens on: the connection is refused at the TCP phase.
    let dead = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port().to_string()
    };
    let moved = mailsave.run(&["accounts", "edit", "Plain", "--port", &dead, "--name", "Gone"]);
    assert_eq!(moved.code, 0, "{moved:?}");
    let refused = mailsave.run_with_password(&["--json", "accounts", "test", "Gone"], "wrong-canary-71");
    assert_eq!(refused.code, 2, "{refused:?}");
    let report = refused.json();
    assert_eq!(report["report"]["failure"]["phase"], "tcp");
    assert_eq!(report["report"]["failure"]["code"], "connection_refused");
    assert_eq!(report["report"]["commands"], serde_json::Value::Null);
    let folders = mailsave.run_with_password(&["folders", "Gone"], "wrong-canary-71");
    assert_eq!(folders.code, 2, "{folders:?}");
    assert!(
        folders.stderr.contains("The folders could not be listed."),
        "{folders:?}"
    );
    assert!(folders.stderr.contains("refused the connection"), "{folders:?}");

    // Removing says what was and was not touched.
    let removed = mailsave.run(&["--json", "accounts", "remove", "Gone"]);
    assert_eq!(removed.code, 0, "{removed:?}");
    assert_eq!(removed.json()["command"], "accounts remove");
    let listed = mailsave.run(&["accounts", "list"]);
    assert!(listed.stdout.contains("No accounts are saved yet"), "{listed:?}");

    mailsave.assert_canary_nowhere("wrong-canary-71");
}

#[test]
fn accounts_are_validated_listed_and_never_take_a_password_as_an_argument() {
    let mailsave = Mailsave::new();
    // CLI-1: there is no option that takes a password.
    let rejected = mailsave.run(&[
        "accounts",
        "add",
        "--name",
        "X",
        "--host",
        "mail.example.com",
        "--username",
        "ada",
        "--password",
        CANARY,
    ]);
    assert_eq!(rejected.code, 2, "{rejected:?}");
    assert!(rejected.stderr.contains("unexpected argument"), "{rejected:?}");

    // Without a password source and nobody to ask, nothing is saved.
    let unasked = mailsave.run(&[
        "accounts",
        "add",
        "--name",
        "X",
        "--host",
        "mail.example.com",
        "--username",
        "ada",
    ]);
    assert_eq!(unasked.code, 3, "{unasked:?}");
    assert!(unasked.stderr.contains("--password-stdin"), "{unasked:?}");

    // The engine's validation is what refuses a bad host.
    let bad = mailsave.run(&[
        "accounts",
        "add",
        "--name",
        "X",
        "--host",
        "imap://mail.example.com",
        "--username",
        "ada",
        "--do-not-save-password",
    ]);
    assert_eq!(bad.code, 2, "{bad:?}");
    assert!(bad.stderr.contains("The server host is not valid"), "{bad:?}");
    let misplaced = mailsave.run(&[
        "accounts",
        "add",
        "--name",
        "X",
        "--host",
        "mail.example.com",
        "--username",
        "ada",
        "--tenant-id",
        "contoso",
        "--do-not-save-password",
    ]);
    assert_eq!(misplaced.code, 2, "{misplaced:?}");

    // Defaults: Strict, implicit TLS, port 993; STARTTLS gives port 143.
    let added = mailsave.run(&[
        "--json",
        "accounts",
        "add",
        "--name",
        "Work",
        "--host",
        "Mail.Example.com",
        "--username",
        "ada",
        "--email",
        "ada@example.com",
        "--connection",
        "implicit-tls",
        "--do-not-save-password",
    ]);
    assert_eq!(added.code, 0, "{added:?}");
    let account = &added.json()["account"];
    assert_eq!(account["host"], "mail.example.com");
    assert_eq!(account["port"], 993);
    assert_eq!(account["securityProfile"], "strict");
    assert_eq!(account["transport"], "implicit_tls");
    assert_eq!(account["weakSecurity"], false);
    assert_eq!(account["secretStorage"], "session_only");
    let starttls = mailsave.run(&[
        "--json",
        "accounts",
        "add",
        "--name",
        "Upgrade",
        "--host",
        "mail.example.com",
        "--username",
        "bob",
        "--connection",
        "starttls",
        "--do-not-save-password",
    ]);
    assert_eq!(starttls.json()["account"]["port"], 143);
    assert_eq!(starttls.json()["account"]["transport"], "starttls");

    // A Microsoft account has no password to give.
    let with_password = mailsave.run_with_stdin(
        &[
            "accounts",
            "add",
            "--name",
            "Office",
            "--host",
            "outlook.office365.com",
            "--username",
            "ada@example.com",
            "--auth",
            "microsoft",
            "--password-stdin",
        ],
        CANARY,
    );
    assert_eq!(with_password.code, 2, "{with_password:?}");
    assert!(with_password.stderr.contains("Nothing was saved"), "{with_password:?}");

    // A Microsoft account can be saved; the warning says it cannot connect yet.
    let microsoft = mailsave.run(&[
        "accounts",
        "add",
        "--name",
        "Office",
        "--host",
        "outlook.office365.com",
        "--username",
        "ada@example.com",
        "--auth",
        "microsoft",
        "--tenant-id",
        "contoso.onmicrosoft.com",
    ]);
    assert_eq!(microsoft.code, 1, "{microsoft:?}");
    assert!(
        microsoft.stdout.contains("cannot sign in with Microsoft yet"),
        "{microsoft:?}"
    );
    // Microsoft sign-in stays on Strict: the engine refuses anything else.
    let weakened = mailsave.run(&[
        "accounts",
        "edit",
        "Office",
        "--security",
        "legacy-tls",
        "--accept-legacy-tls-risk",
    ]);
    assert_eq!(weakened.code, 2, "{weakened:?}");
    assert!(
        weakened.stderr.contains("Microsoft sign-in only works with the Strict"),
        "{weakened:?}"
    );

    let listed = mailsave.run(&["accounts", "list"]);
    assert_eq!(listed.code, 0);
    assert!(listed.stdout.contains("Work  [Strict]"), "{listed:?}");
    assert!(
        listed.stdout.contains("ada at mail.example.com:993, implicit TLS"),
        "{listed:?}"
    );
    assert!(listed.stdout.contains("password asked for each time"), "{listed:?}");
    assert!(listed.stdout.contains("Email: ada@example.com"), "{listed:?}");
    assert!(listed.stdout.contains("Office  [Strict]"), "{listed:?}");
    assert!(listed.stdout.contains("Microsoft sign-in"), "{listed:?}");
    assert!(
        listed.stdout.contains("Not tested since its settings last changed"),
        "{listed:?}"
    );
    let json = mailsave.run(&["--json", "accounts", "list"]).json();
    assert_eq!(json["command"], "accounts list");
    assert_eq!(json["status"], "ok");
    assert_eq!(json["accounts"].as_array().unwrap().len(), 3);

    // An account is found by its ID as well as its name.
    let id = json["accounts"][0]["id"].as_str().unwrap().to_owned();
    let renamed = mailsave.run(&["--json", "accounts", "edit", &id, "--username", "carol"]);
    assert_eq!(renamed.code, 0, "{renamed:?}");
    assert_eq!(renamed.json()["account"]["username"], "carol");

    // The environment variable names the data folder too; the option wins.
    let via_env = std::process::Command::new(env!("CARGO_BIN_EXE_mailsave"))
        .args(["--json", "accounts", "list"])
        .env("MAILSAVE_DATA_DIR", mailsave.data_dir())
        .output()
        .unwrap();
    let via_env: serde_json::Value = serde_json::from_slice(&via_env.stdout).unwrap();
    assert_eq!(via_env["accounts"].as_array().unwrap().len(), 3);
    let elsewhere = tempfile::tempdir().unwrap();
    let overridden = std::process::Command::new(env!("CARGO_BIN_EXE_mailsave"))
        .args(["--json", "accounts", "list", "--data-dir"])
        .arg(elsewhere.path())
        .env("MAILSAVE_DATA_DIR", mailsave.data_dir())
        .output()
        .unwrap();
    let overridden: serde_json::Value = serde_json::from_slice(&overridden.stdout).unwrap();
    assert_eq!(overridden["accounts"], serde_json::json!([]));

    // A data folder that cannot be used is an error, never an empty start.
    let file = elsewhere.path().join("a-file");
    std::fs::write(&file, b"not a folder").unwrap();
    let blocked = std::process::Command::new(env!("CARGO_BIN_EXE_mailsave"))
        .args(["accounts", "list", "--data-dir"])
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(blocked.status.code(), Some(2));
    assert!(!blocked.stderr.is_empty());

    mailsave.assert_canary_nowhere(CANARY);
}

#[cfg(feature = "legacy-tls")]
#[test]
fn a25_a_tls_1_0_server_fails_under_strict_naming_legacy_tls_and_works_after_opting_in() {
    use openssl::ssl::SslVersion;
    use tls_support::openssl_servers::{Old, openssl_server, rsa_pki};

    let mailsave = Mailsave::new();
    let server = start(
        Prelude::Implicit,
        openssl_server(
            &rsa_pki().self_signed,
            Old {
                only: Some(SslVersion::TLS1),
                ..Old::default()
            },
        ),
    );
    let fingerprint = rsa_pki().self_signed.fingerprint().to_string();
    add(&mailsave, "Museum", &server, &[]);

    // Strict fails, names Legacy TLS, and made exactly one connection.
    let failed = mailsave.run_with_password(&["accounts", "test", "Museum"], CANARY);
    assert_eq!(failed.code, 3, "{failed:?}");
    assert!(failed.stderr.contains("Legacy TLS"), "{failed:?}");
    assert!(
        failed.stderr.contains("MailSave never switches to it by itself"),
        "{failed:?}"
    );
    assert_eq!(
        server.connections(),
        1,
        "exactly one connection attempt, nothing weaker tried"
    );
    let report = mailsave
        .run_with_password(&["--json", "accounts", "test", "Museum"], CANARY)
        .json();
    assert_eq!(report["report"]["failure"]["phase"], "tls");
    assert_eq!(report["report"]["failure"]["code"], "tls_version_too_old");
    assert_eq!(report["report"]["failure"]["suggestion"]["code"], "legacy_tls");
    assert_eq!(server.connections(), 2);
    assert_eq!(profile_of(&mailsave, "Museum"), "strict");

    // The diagnostic runs only because it was asked for, says so, and
    // sends no IMAP command.
    let diagnosed = mailsave.run(&["accounts", "diagnose", "Museum"]);
    assert_eq!(diagnosed.code, 0, "{diagnosed:?}");
    assert!(diagnosed.stdout.contains("No password is sent"), "{diagnosed:?}");
    assert!(diagnosed.stdout.contains("best offer is TLS 1.0"), "{diagnosed:?}");
    assert!(
        diagnosed.stdout.contains("only the Legacy TLS profile can connect"),
        "{diagnosed:?}"
    );
    assert!(diagnosed.stdout.contains("it is self-signed"), "{diagnosed:?}");
    let diagnosis = mailsave.run(&["--json", "accounts", "diagnose", "Museum"]).json();
    assert_eq!(diagnosis["diagnosis"]["tlsVersion"], "TLS 1.0");
    assert_eq!(diagnosis["diagnosis"]["needsLegacyTls"], true);
    assert_eq!(
        diagnosis["diagnosis"]["certificateProblems"],
        serde_json::json!(["self_signed"])
    );
    assert!(diagnosis["notice"].as_str().unwrap().contains("Legacy TLS settings"));
    assert!(server.commands().is_empty());
    assert_eq!(profile_of(&mailsave, "Museum"), "strict", "diagnosing changes nothing");

    // Opting in needs the acknowledgement, which states what is exposed.
    let unacknowledged = mailsave.run(&["accounts", "edit", "Museum", "--security", "legacy-tls"]);
    assert_eq!(unacknowledged.code, 3, "{unacknowledged:?}");
    assert!(
        unacknowledged.stderr.contains("known to be breakable"),
        "{unacknowledged:?}"
    );
    assert!(
        unacknowledged.stderr.contains("--accept-legacy-tls-risk"),
        "{unacknowledged:?}"
    );
    assert_eq!(profile_of(&mailsave, "Museum"), "strict");
    let chosen = mailsave.run(&[
        "accounts",
        "edit",
        "Museum",
        "--security",
        "legacy-tls",
        "--accept-legacy-tls-risk",
    ]);
    assert_eq!(chosen.code, 0, "{chosen:?}");
    assert!(chosen.stdout.contains("[LEGACY TLS: weak encryption]"), "{chosen:?}");

    // The old server's certificate is self-signed, as they usually are:
    // the next failure is about the certificate, and pinning fixes it.
    let certificate = mailsave.run_with_password(&["--json", "accounts", "test", "Museum"], CANARY);
    assert_eq!(certificate.code, 3, "{certificate:?}");
    assert_eq!(certificate.json()["report"]["failure"]["code"], "certificate_rejected");
    let pinned = mailsave.run(&["accounts", "pin", "Museum", "--yes", "--fingerprint", &fingerprint]);
    assert_eq!(pinned.code, 0, "{pinned:?}");
    assert_eq!(profile_of(&mailsave, "Museum"), "legacy_tls_pinned");

    // Now it works, and the report records the profile and what was used.
    let passed = mailsave.run_with_password(&["--json", "accounts", "test", "Museum"], CANARY);
    assert_eq!(passed.code, 0, "{passed:?}");
    let report = passed.json();
    assert_eq!(report["report"]["succeeded"], true);
    assert_eq!(report["report"]["account"]["securityProfile"], "legacy_tls_pinned");
    assert_eq!(report["report"]["account"]["weakSecurity"], true);
    assert_eq!(report["report"]["security"]["profile"], "legacy_tls_pinned");
    assert_eq!(report["report"]["security"]["tlsVersion"], "TLS 1.0");
    assert_eq!(report["report"]["security"]["tlsLibrary"], "OpenSSL");
    assert_read_only(&report["report"]);
    let listed = mailsave.run(&["accounts", "list"]);
    assert!(
        listed
            .stdout
            .contains("Museum  [LEGACY TLS with pinned certificate: weak encryption]"),
        "{listed:?}"
    );
    let text = mailsave.run_with_password(&["folders", "Museum"], CANARY);
    assert_eq!(text.code, 0, "{text:?}");
    assert!(
        text.stdout.contains("Warning: This connection uses old encryption"),
        "{text:?}"
    );
    assert!(text.stdout.contains("Security: TLS 1.0 with"), "{text:?}");
    assert!(text.stdout.contains("  INBOX"), "{text:?}");
    assert!(text.stdout.contains("1 folders."), "{text:?}");

    // A25: after opting in, a backup succeeds over TLS 1.0, and its report
    // records the profile, what was really negotiated, and the advice to
    // change the password (SEC-5, SEC-6). The test server's one folder is
    // empty, so this proves the journey over the old protocol, not volume.
    let backups = tempfile::tempdir().unwrap();
    let archive = backups.path().join("Museum.mailarc");
    let backup = mailsave.run_with_password(
        &["--json", "backup", "Museum", "--archive", &archive.to_string_lossy()],
        CANARY,
    );
    assert_eq!(backup.code, 0, "{backup:?}");
    let backup = backup.json();
    assert_eq!(backup["job"]["state"], "completed");
    assert_eq!(backup["report"]["securityProfile"], "legacy_tls_pinned");
    assert_eq!(backup["report"]["security"]["tlsVersion"], "TLS 1.0");
    assert_eq!(backup["report"]["security"]["encrypted"], true);
    assert_eq!(backup["report"]["weakSecurity"], true);
    assert!(
        backup["report"]["recommendations"][0]
            .as_str()
            .unwrap()
            .contains("Change this account's password"),
        "{backup}"
    );
    assert_eq!(backup["report"]["archiveComplete"], true);
    assert_eq!(backup["plan"]["securityProfile"], "legacy_tls_pinned");
    assert_read_only(&backup["report"]);
    let shown = mailsave.run(&["archives", "show", &archive.to_string_lossy()]);
    assert_eq!(shown.code, 0, "{shown:?}");
    assert!(shown.stdout.contains("Account \"Museum\""), "{shown:?}");

    // Going back to Strict forgets the pin; the old server fails again.
    let back = mailsave.run(&["accounts", "edit", "Museum", "--security", "strict"]);
    assert_eq!(back.code, 0, "{back:?}");
    assert_eq!(profile_of(&mailsave, "Museum"), "strict");

    // Diagnosing a server that does not answer fails cleanly.
    let dead = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port().to_string()
    };
    mailsave.run(&["accounts", "edit", "Museum", "--port", &dead]);
    let undiagnosed = mailsave.run(&["--json", "accounts", "diagnose", "Museum"]);
    assert_eq!(undiagnosed.code, 2, "{undiagnosed:?}");
    assert_eq!(undiagnosed.json()["failure"]["phase"], "tcp");

    mailsave.assert_canary_nowhere(CANARY);
}

#[test]
fn a_starttls_account_upgrades_before_anything_else_is_sent() {
    let mailsave = Mailsave::new();
    let server = start(Prelude::StartTls, modern(&pki().self_signed));
    let fingerprint = pki().self_signed.fingerprint().to_string();
    add(&mailsave, "Upgrade", &server, &["--connection", "starttls"]);
    let pinned = mailsave.run(&["accounts", "pin", "Upgrade", "--yes", "--fingerprint", &fingerprint]);
    assert_eq!(pinned.code, 0, "{pinned:?}");
    let passed = mailsave.run_with_password(&["--json", "accounts", "test", "Upgrade"], CANARY);
    assert_eq!(passed.code, 0, "{passed:?}");
    let report = passed.json();
    assert_eq!(report["report"]["security"]["transport"], "starttls");
    assert_eq!(report["report"]["security"]["encrypted"], true);
    assert!(
        report["report"]["phases"][3]["detail"]
            .as_str()
            .unwrap()
            .contains("before STARTTLS")
    );
    mailsave.assert_canary_nowhere(CANARY);
}
