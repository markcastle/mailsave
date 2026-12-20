//! Shared by the end-to-end tests: runs the real `mailsave` program with
//! its own data folder and collects everything it printed.
//!
//! No test touches the operating system's credential store: accounts are
//! added with `--do-not-save-password` and the password is given on
//! standard input each time, which is one of the two ways the program
//! accepts one. No test types at a keyboard: standard input is a pipe, so
//! the program never prompts.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use serde_json::Value;

/// What one run of the program produced.
#[derive(Debug, Clone)]
pub struct Run {
    /// The exit code.
    pub code: i32,
    /// Standard output.
    pub stdout: String,
    /// Standard error.
    pub stderr: String,
}

impl Run {
    /// Standard output as the one JSON object `--json` promises.
    pub fn json(&self) -> Value {
        assert_eq!(self.stdout.lines().count(), 1, "one JSON object, one line: {self:?}");
        serde_json::from_str(&self.stdout).unwrap_or_else(|error| panic!("not JSON ({error}): {self:?}"))
    }

    /// Both streams together.
    pub fn text(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }
}

/// The program with an isolated data folder. Every run is remembered, so a
/// test can check at the end that a canary appeared in none of them.
pub struct Mailsave {
    dir: tempfile::TempDir,
    runs: Mutex<Vec<Run>>,
}

impl Mailsave {
    pub fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            runs: Mutex::new(Vec::new()),
        }
    }

    /// The data folder.
    pub fn data_dir(&self) -> &Path {
        self.dir.path()
    }

    /// Runs `mailsave --data-dir <folder> <args>` with `stdin` on standard
    /// input.
    pub fn run_with_stdin(&self, args: &[&str], stdin: &str) -> Run {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mailsave"))
            .arg("--data-dir")
            .arg(self.dir.path())
            .args(args)
            .env_remove("MAILSAVE_DATA_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the mailsave program could not be started");
        // The program may exit without reading its input; that is fine.
        let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
        let output = child.wait_with_output().unwrap();
        let run = Run {
            code: output.status.code().expect("the program was killed by a signal"),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        };
        self.runs.lock().unwrap().push(run.clone());
        run
    }

    /// Runs the program with nothing on standard input.
    pub fn run(&self, args: &[&str]) -> Run {
        self.run_with_stdin(args, "")
    }

    /// Runs a command that signs in, giving `password` on standard input.
    pub fn run_with_password(&self, args: &[&str], password: &str) -> Run {
        let mut all = args.to_vec();
        all.push("--password-stdin");
        self.run_with_stdin(&all, &format!("{password}\n"))
    }

    /// A17: `canary` is in nothing the program printed and in no file
    /// under its data folder.
    pub fn assert_canary_nowhere(&self, canary: &str) {
        for run in self.runs.lock().unwrap().iter() {
            assert!(
                !run.stdout.contains(canary),
                "the canary is in standard output: {run:?}"
            );
            assert!(!run.stderr.contains(canary), "the canary is in standard error: {run:?}");
        }
        let mut files = 0;
        let mut pending = vec![self.dir.path().to_path_buf()];
        while let Some(folder) = pending.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    files += 1;
                    let bytes = std::fs::read(&path).unwrap();
                    assert!(
                        !bytes.windows(canary.len()).any(|window| window == canary.as_bytes()),
                        "the canary is in {}",
                        path.display()
                    );
                }
            }
        }
        assert!(files > 0, "the data folder should hold the application database");
    }
}

/// The names of the commands a report says were sent.
pub fn commands_sent(report: &Value) -> Vec<String> {
    report["commands"]["sent"]
        .as_array()
        .expect("the report lists the commands sent")
        .iter()
        .map(|entry| entry["command"].as_str().unwrap().to_owned())
        .collect()
}

/// A22 at this layer: the report says every command was read-only, lists
/// no violation, and names only commands a source mailbox allows.
pub fn assert_read_only(report: &Value) {
    assert_eq!(report["commands"]["readOnly"], true, "{report}");
    assert_eq!(report["commands"]["violations"], serde_json::json!([]), "{report}");
    const ALLOWED: &[&str] = &[
        "CAPABILITY",
        "NOOP",
        "LOGOUT",
        "LOGIN",
        "AUTHENTICATE",
        "NAMESPACE",
        "LIST",
        "XLIST",
        "EXAMINE",
        "STATUS",
        "UID FETCH",
        "FETCH",
    ];
    for command in commands_sent(report) {
        assert!(
            ALLOWED.contains(&command.as_str()),
            "{command} is not a read-only command"
        );
    }
}
