//! The account commands inside this process, with a pretend person at the
//! keyboard and a pretend system credential store.
//!
//! The end-to-end tests in `tests/` run the real program, which can never
//! be asked at a keyboard there and must not touch the real credential
//! store. These tests cover exactly those two paths: passwords typed at a
//! prompt, and passwords kept in (or refused by) the system store. The
//! servers are the engine's in-process test servers on 127.0.0.1.

#[path = "../../mailsave-core/tests/tls_support/mod.rs"]
mod tls_support;

use std::collections::HashSet;
use std::ffi::OsString;
use std::sync::{Mutex, OnceLock};

use mailsave_core::credentials::{CredentialError, CredentialStore, Secret, SecretKind, SessionCredentialStore};
use mailsave_core::ids::AccountId;
use mailsave_update::{Check, Platform, Release, UpdateError};
use serde_json::Value;
use tls_support::{Prelude, ServerTls, TestServer, modern, pki};

use crate::exit::Exit;
use crate::terminal::testing::Scripted;
use crate::{World, run, update};

const CANARY: &str = "canary-Pa55w0rd-unit-c41d";

struct NoUpdates;

impl update::Updates for NoUpdates {
    fn check(&self, current: &str) -> Result<Check, UpdateError> {
        Ok(Check::UpToDate { latest: current.into() })
    }
    fn download(&self, _: &Release, _: Platform) -> Result<Vec<u8>, UpdateError> {
        unreachable!("these tests never update")
    }
    fn swap_in(&self, _: &[u8]) -> Result<(), UpdateError> {
        unreachable!("these tests never update")
    }
}

/// A stand-in for the operating system's credential store that can be told
/// to fail like a locked keyring.
#[derive(Default)]
struct Keyring {
    inner: SessionCredentialStore,
    failing: Mutex<HashSet<&'static str>>,
}

impl Keyring {
    fn lock(&self, operations: &[&'static str]) {
        self.failing.lock().unwrap().extend(operations);
    }

    fn check(&self, operation: &'static str) -> Result<(), CredentialError> {
        if self.failing.lock().unwrap().contains(operation) {
            Err(CredentialError::Unavailable {
                detail: "the keyring is locked".to_owned(),
            })
        } else {
            Ok(())
        }
    }
}

impl CredentialStore for Keyring {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<Secret>, CredentialError> {
        self.check("get")?;
        self.inner.get(account, kind)
    }
    fn set(&self, account: AccountId, kind: SecretKind, secret: &Secret) -> Result<(), CredentialError> {
        self.check("set")?;
        self.inner.set(account, kind, secret)
    }
    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<bool, CredentialError> {
        self.check("delete")?;
        self.inner.delete(account, kind)
    }
}

/// One data folder and one keyring, used by several runs of the program.
struct Setup {
    dir: tempfile::TempDir,
    keyring: Keyring,
}

struct Ran {
    exit: Exit,
    out: String,
    err: String,
}

impl Ran {
    fn json(&self) -> Value {
        serde_json::from_str(&self.out).unwrap_or_else(|error| panic!("not JSON ({error}): {}", self.out))
    }
}

impl Setup {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            keyring: Keyring::default(),
        }
    }

    /// Runs one command line with `terminal` as the person and the input.
    fn run(&self, terminal: &Scripted, args: &[&str]) -> Ran {
        let world = World {
            updates: &NoUpdates,
            platform: Some(Platform::LinuxX64),
            credentials: &self.keyring,
            terminal,
            // The folder comes from the environment here, the other way in.
            data_dir_from_environment: Some(OsString::from(self.dir.path())),
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let args = std::iter::once("mailsave")
            .chain(args.iter().copied())
            .map(OsString::from)
            .collect();
        let exit = run(args, &world, &mut out, &mut err);
        let ran = Ran {
            exit,
            out: String::from_utf8(out).unwrap(),
            err: String::from_utf8(err).unwrap(),
        };
        assert!(
            !ran.out.contains(CANARY) && !ran.err.contains(CANARY),
            "the canary was printed"
        );
        ran
    }

    fn id_of(&self, name: &str) -> AccountId {
        let listed = self.run(&Scripted::default(), &["--json", "accounts", "list"]).json();
        let account = listed["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|account| account["displayName"] == name)
            .unwrap_or_else(|| panic!("no account {name}"))
            .clone();
        AccountId::parse(account["id"].as_str().unwrap()).unwrap()
    }
}

fn servers() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap()
    })
}

fn plain_server() -> TestServer {
    servers().block_on(TestServer::start(Prelude::Plain, ServerTls::None))
}

/// The options that add a Plaintext account for a server on this machine.
fn add_args<'a>(name: &'a str, port: &'a str) -> Vec<&'a str> {
    vec![
        "accounts",
        "add",
        "--name",
        name,
        "--host",
        "127.0.0.1",
        "--port",
        port,
        "--username",
        "ada",
        "--security",
        "plaintext",
        "--accept-plaintext-risk",
    ]
}

#[test]
fn a_password_from_standard_input_is_kept_in_the_system_store_and_used_from_there() {
    let setup = Setup::new();
    let server = plain_server();
    let port = server.addr.port().to_string();
    let mut args = add_args("Stored", &port);
    args.push("--password-stdin");
    let added = setup.run(&Scripted::piped(&format!("{CANARY}\nignored second line\n")), &args);
    assert_eq!(added.exit, Exit::Success, "{}", added.err);
    assert!(added.out.contains("Added \"Stored\""), "{}", added.out);

    let id = setup.id_of("Stored");
    assert_eq!(
        setup.keyring.get(id, SecretKind::Password).unwrap().unwrap().expose(),
        CANARY
    );
    let listed = setup.run(&Scripted::default(), &["accounts", "list"]);
    assert!(
        listed.out.contains("password in the system credential store"),
        "{}",
        listed.out
    );

    // No input and nobody at the keyboard: the stored password is enough.
    let tested = setup.run(&Scripted::default(), &["--json", "accounts", "test", "Stored"]);
    assert_eq!(tested.exit, Exit::Success, "{}", tested.err);
    assert_eq!(tested.json()["report"]["succeeded"], true);
    assert!(server.commands().iter().any(|command| command.contains(CANARY)));

    // Removing the account removes the password from the store.
    let removed = setup.run(&Scripted::default(), &["accounts", "remove", "Stored"]);
    assert_eq!(removed.exit, Exit::Success, "{}", removed.err);
    assert!(removed.out.contains("were not touched"), "{}", removed.out);
    assert_eq!(setup.keyring.get(id, SecretKind::Password).unwrap(), None);
}

#[test]
fn a_person_at_the_keyboard_is_asked_for_the_password_without_it_being_shown() {
    let setup = Setup::new();
    let port = plain_server().addr.port().to_string();
    let person = Scripted::person(&[CANARY], &[]);
    let added = setup.run(&person, &add_args("Typed", &port));
    assert_eq!(added.exit, Exit::Success, "{}", added.err);
    assert_eq!(*person.shown.borrow(), ["Password for ada: "]);
    let id = setup.id_of("Typed");
    assert_eq!(
        setup.keyring.get(id, SecretKind::Password).unwrap().unwrap().expose(),
        CANARY
    );

    // An empty answer, or a terminal that goes away, saves nothing.
    for person in [Scripted::person(&[""], &[]), Scripted::person(&[], &[])] {
        let refused = setup.run(&person, &add_args("Empty", &port));
        assert_eq!(refused.exit, Exit::Failed);
        assert!(refused.err.contains("Nothing was saved"), "{}", refused.err);
    }
    let empty_input = {
        let mut args = add_args("Empty", &port);
        args.push("--password-stdin");
        setup.run(&Scripted::piped(""), &args)
    };
    assert_eq!(empty_input.exit, Exit::Failed);
    let listed = setup.run(&Scripted::default(), &["--json", "accounts", "list"]).json();
    assert_eq!(listed["accounts"].as_array().unwrap().len(), 1);
}

#[test]
fn when_the_system_store_cannot_keep_the_password_the_person_is_asked_each_time_and_told_why() {
    let setup = Setup::new();
    let server = plain_server();
    let port = server.addr.port().to_string();
    setup.keyring.lock(&["set"]);

    let mut args = add_args("Unkept", &port);
    args.push("--password-stdin");
    args.insert(0, "--json");
    let added = setup.run(&Scripted::piped(CANARY), &args);
    assert_eq!(added.exit, Exit::Warnings, "{}", added.err);
    let added = added.json();
    assert_eq!(added["status"], "warnings");
    assert_eq!(added["account"]["secretStorage"], "session_only");
    let warning = added["warnings"][0].as_str().unwrap();
    assert!(warning.contains("The password was not saved"), "{warning}");
    assert!(warning.contains("the keyring is locked"), "{warning}");
    assert!(warning.contains("ask for it each time"), "{warning}");

    // At the keyboard: asked, with the reason.
    let person = Scripted::person(&[CANARY], &[]);
    let tested = setup.run(&person, &["accounts", "test", "Unkept"]);
    assert_eq!(tested.exit, Exit::Success, "{}", tested.err);
    let prompt = person.shown.borrow()[0].clone();
    assert!(prompt.contains("because its password is not saved"), "{prompt}");
    assert!(prompt.ends_with("Password for ada: "), "{prompt}");

    // Not at the keyboard and nothing on standard input: needs the person.
    let unasked = setup.run(&Scripted::default(), &["accounts", "test", "Unkept"]);
    assert_eq!(unasked.exit, Exit::NeedsAttention);
    assert!(unasked.err.contains("--password-stdin"), "{}", unasked.err);
    // An empty answer at the prompt is the same as no password.
    let silent = setup.run(&Scripted::person(&[""], &[]), &["accounts", "test", "Unkept"]);
    assert_eq!(silent.exit, Exit::NeedsAttention);

    // The folder list asks the same way.
    let person = Scripted::person(&[CANARY], &[]);
    let folders = setup.run(&person, &["folders", "Unkept", "--inventory"]);
    assert_eq!(folders.exit, Exit::Success, "{}", folders.err);
    assert!(
        folders.out.contains("INBOX  0 messages, 0 bytes, UIDVALIDITY 1"),
        "{}",
        folders.out
    );
    assert!(
        folders.out.contains("1 folders counted: 0 messages, 0 bytes."),
        "{}",
        folders.out
    );
}

#[test]
fn a_store_that_is_locked_later_or_has_lost_the_password_leads_to_a_prompt_with_the_reason() {
    let setup = Setup::new();
    let server = plain_server();
    let port = server.addr.port().to_string();
    let mut args = add_args("Kept", &port);
    args.push("--password-stdin");
    assert_eq!(setup.run(&Scripted::piped(CANARY), &args).exit, Exit::Success);
    let id = setup.id_of("Kept");

    // The password disappears from the store (deleted by hand, say).
    setup.keyring.delete(id, SecretKind::Password).unwrap();
    let person = Scripted::person(&[CANARY], &[]);
    let tested = setup.run(&person, &["accounts", "test", "Kept"]);
    assert_eq!(tested.exit, Exit::Success, "{}", tested.err);
    assert!(
        person.shown.borrow()[0].contains("because no password for it is in the system credential store"),
        "{:?}",
        person.shown.borrow()
    );

    // The store is locked.
    setup.keyring.lock(&["get"]);
    let person = Scripted::person(&[CANARY], &[]);
    let tested = setup.run(&person, &["accounts", "test", "Kept"]);
    assert_eq!(tested.exit, Exit::Success, "{}", tested.err);
    assert!(
        person.shown.borrow()[0].contains("the keyring is locked"),
        "{:?}",
        person.shown.borrow()
    );

    // Removing while the store is locked warns that the password is still there.
    setup.keyring.lock(&["delete"]);
    let removed = setup.run(&Scripted::default(), &["--json", "accounts", "remove", "Kept"]);
    assert_eq!(removed.exit, Exit::Warnings, "{}", removed.err);
    assert!(
        removed.json()["warnings"][0]
            .as_str()
            .unwrap()
            .contains("could not be removed from the system credential store")
    );
}

#[test]
fn pinning_at_the_keyboard_shows_the_certificate_and_needs_the_word_yes() {
    let setup = Setup::new();
    let server = servers().block_on(TestServer::start(Prelude::Implicit, modern(&pki().self_signed)));
    let port = server.addr.port().to_string();
    let fingerprint = pki().self_signed.fingerprint().to_string();
    let added = setup.run(
        &Scripted::default(),
        &[
            "accounts",
            "add",
            "--name",
            "Home",
            "--host",
            "127.0.0.1",
            "--port",
            &port,
            "--username",
            "ada",
            "--do-not-save-password",
        ],
    );
    assert_eq!(added.exit, Exit::Success, "{}", added.err);

    // Anything but "yes" pins nothing.
    for answers in [&["no"][..], &[""], &[]] {
        let person = Scripted::person(&[], answers);
        let declined = setup.run(&person, &["accounts", "pin", "Home"]);
        assert_eq!(declined.exit, Exit::NeedsAttention);
        assert!(declined.err.contains("Nothing was pinned"), "{}", declined.err);
        // The details were shown before the question was asked.
        assert!(declined.out.contains("it is self-signed"), "{}", declined.out);
        assert!(declined.out.contains(&fingerprint), "{}", declined.out);
        assert!(person.shown.borrow()[0].contains("Type yes to pin it"));
    }
    // An expected fingerprint that does not match stops before the question.
    let person = Scripted::person(&[], &["yes"]);
    let other = "11".repeat(32);
    let mismatch = setup.run(&person, &["accounts", "pin", "Home", "--fingerprint", &other]);
    assert_eq!(mismatch.exit, Exit::Failed);
    assert!(person.shown.borrow().is_empty(), "no question after a mismatch");

    let person = Scripted::person(&[], &["YES"]);
    let pinned = setup.run(&person, &["accounts", "pin", "Home", "--fingerprint", &fingerprint]);
    assert_eq!(pinned.exit, Exit::Success, "{}", pinned.err);
    assert!(pinned.out.contains("Pinned."), "{}", pinned.out);
    assert!(pinned.out.contains("[Pinned certificate]"), "{}", pinned.out);
    let tested = setup.run(
        &Scripted::piped(CANARY),
        &["accounts", "test", "Home", "--password-stdin"],
    );
    assert_eq!(tested.exit, Exit::Success, "{}", tested.err);
    assert!(tested.out.contains("Certificate SHA-256: "), "{}", tested.out);
}

#[test]
fn a_failure_that_pinning_cannot_fix_is_explained_and_nothing_is_pinned() {
    let setup = Setup::new();
    // A plain server where the account expects implicit TLS: not a
    // certificate problem.
    let port = plain_server().addr.port().to_string();
    let added = setup.run(
        &Scripted::default(),
        &[
            "accounts",
            "add",
            "--name",
            "NoTls",
            "--host",
            "127.0.0.1",
            "--port",
            &port,
            "--username",
            "ada",
            "--do-not-save-password",
        ],
    );
    assert_eq!(added.exit, Exit::Success, "{}", added.err);
    let attempt = setup.run(
        &Scripted::person(&[], &["yes"]),
        &["--json", "accounts", "pin", "NoTls"],
    );
    assert_eq!(
        attempt.exit,
        Exit::NeedsAttention,
        "the Plaintext suggestion needs the person"
    );
    let json = attempt.json();
    assert_eq!(json["pinned"], false);
    assert_eq!(json["inspection"]["failure"]["code"], "not_tls");
    assert_eq!(json["inspection"]["pinnableFingerprint"], Value::Null);
    assert!(attempt.err.contains("Nothing was pinned"), "{}", attempt.err);
}

#[test]
fn a_data_folder_that_cannot_be_opened_is_an_error_for_every_account_command() {
    let dir = tempfile::tempdir().unwrap();
    let blocked = dir.path().join("a-file");
    std::fs::write(&blocked, b"not a folder").unwrap();
    let world = World {
        updates: &NoUpdates,
        platform: Some(Platform::LinuxX64),
        credentials: &Keyring::default(),
        terminal: &Scripted::default(),
        data_dir_from_environment: None,
    };
    for (command, name) in [
        (&["accounts", "list"][..], "accounts list"),
        (&["folders", "x"], "folders"),
    ] {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let args = ["mailsave", "--json", "--data-dir"]
            .into_iter()
            .map(OsString::from)
            .chain([blocked.clone().into_os_string()])
            .chain(command.iter().map(OsString::from))
            .collect();
        assert_eq!(run(args, &world, &mut out, &mut err), Exit::Failed);
        let json: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(json["status"], "failed");
        assert_eq!(json["command"], name);
        let message = String::from_utf8(err).unwrap();
        assert!(message.chars().next().unwrap().is_uppercase(), "{message}");
    }
}
