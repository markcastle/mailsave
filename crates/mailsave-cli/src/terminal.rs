//! The person at the keyboard, and standard input.
//!
//! Passwords reach this program in exactly two ways (spec CLI-1): typed at
//! the keyboard without being shown, or as the first line of standard
//! input when `--password-stdin` is given. Both are behind [`Terminal`], so
//! the tests can be the person.
//!
//! Nothing is asked at the keyboard unless a person is there: when standard
//! input is not a terminal (a script, a pipe, a test), the commands say
//! what they need and stop instead of waiting for an answer nobody will
//! type.

use std::io::{self, BufRead, IsTerminal, Write};

/// What the commands need from the terminal.
pub trait Terminal {
    /// Whether a person can be asked: standard input is a terminal.
    fn interactive(&self) -> bool;

    /// Asks for a password at the keyboard without showing what is typed.
    ///
    /// # Errors
    ///
    /// The terminal's error, for example when there is none.
    fn ask_password(&self, prompt: &str) -> io::Result<String>;

    /// Asks a question at the keyboard and returns the answer, trimmed.
    ///
    /// # Errors
    ///
    /// The terminal's error.
    fn ask(&self, question: &str) -> io::Result<String>;

    /// Reads the first line of standard input, without its line ending.
    ///
    /// # Errors
    ///
    /// A read error. An empty input is returned as an empty string.
    fn read_stdin_line(&self) -> io::Result<String>;
    /// Whether progress can be drawn on one line that is rewritten in
    /// place: standard error is a terminal. Otherwise progress is plain
    /// lines, so a log file stays readable.
    fn live_progress(&self) -> bool {
        false
    }
}

/// The real terminal and the real standard input.
pub struct RealTerminal;

impl Terminal for RealTerminal {
    fn interactive(&self) -> bool {
        io::stdin().is_terminal()
    }

    fn ask_password(&self, prompt: &str) -> io::Result<String> {
        rpassword::prompt_password(prompt)
    }

    fn ask(&self, question: &str) -> io::Result<String> {
        let mut err = io::stderr();
        write!(err, "{question}")?;
        err.flush()?;
        self.read_stdin_line()
    }

    fn read_stdin_line(&self) -> io::Result<String> {
        first_line(&mut io::stdin().lock())
    }
    fn live_progress(&self) -> bool {
        io::stderr().is_terminal()
    }
}

/// The first line of `input` without its line ending (LF or CRLF).
fn first_line(input: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    input.read_line(&mut line)?;
    while line.ends_with(['\n', '\r']) {
        line.pop();
    }
    Ok(line)
}

#[cfg(test)]
pub mod testing {
    //! A pretend person for the tests.

    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    /// A terminal with scripted answers. Asking for more than was scripted
    /// is an error, like a closed terminal.
    #[derive(Default)]
    pub struct Scripted {
        /// Whether a person is "there".
        pub interactive: bool,
        /// Passwords to "type", in order.
        pub passwords: RefCell<VecDeque<String>>,
        /// Answers to questions, in order.
        pub answers: RefCell<VecDeque<String>>,
        /// The content of standard input.
        pub stdin: RefCell<String>,
        /// Every prompt and question shown.
        pub shown: RefCell<Vec<String>>,
    }

    impl Scripted {
        /// A person at the keyboard who will type these passwords and answers.
        pub fn person(passwords: &[&str], answers: &[&str]) -> Self {
            Self {
                interactive: true,
                passwords: RefCell::new(passwords.iter().map(|text| (*text).to_owned()).collect()),
                answers: RefCell::new(answers.iter().map(|text| (*text).to_owned()).collect()),
                ..Self::default()
            }
        }

        /// Nobody at the keyboard, and this text on standard input.
        pub fn piped(stdin: &str) -> Self {
            Self {
                stdin: RefCell::new(stdin.to_owned()),
                ..Self::default()
            }
        }
    }

    impl Terminal for Scripted {
        fn interactive(&self) -> bool {
            self.interactive
        }

        fn ask_password(&self, prompt: &str) -> io::Result<String> {
            self.shown.borrow_mut().push(prompt.to_owned());
            self.passwords
                .borrow_mut()
                .pop_front()
                .ok_or_else(|| io::Error::other("no terminal"))
        }

        fn ask(&self, question: &str) -> io::Result<String> {
            self.shown.borrow_mut().push(question.to_owned());
            self.answers
                .borrow_mut()
                .pop_front()
                .ok_or_else(|| io::Error::other("no terminal"))
        }

        fn read_stdin_line(&self) -> io::Result<String> {
            let text = self.stdin.borrow().clone();
            first_line(&mut text.as_bytes())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_line_is_read_and_its_ending_is_dropped() {
        assert_eq!(first_line(&mut "secret\nmore\n".as_bytes()).unwrap(), "secret");
        assert_eq!(first_line(&mut "secret\r\n".as_bytes()).unwrap(), "secret");
        assert_eq!(first_line(&mut "no newline".as_bytes()).unwrap(), "no newline");
        assert_eq!(first_line(&mut "".as_bytes()).unwrap(), "");
        // Spaces are part of a password.
        assert_eq!(first_line(&mut " spaced out \n".as_bytes()).unwrap(), " spaced out ");
    }

    #[test]
    fn the_scripted_person_answers_in_order_and_then_is_gone() {
        let person = testing::Scripted::person(&["one"], &["yes"]);
        assert!(person.interactive());
        assert_eq!(person.ask_password("Password: ").unwrap(), "one");
        assert!(person.ask_password("Password: ").is_err());
        assert_eq!(person.ask("Sure? ").unwrap(), "yes");
        assert!(person.ask("Sure? ").is_err());
        assert_eq!(*person.shown.borrow(), ["Password: ", "Password: ", "Sure? ", "Sure? "]);
        let piped = testing::Scripted::piped("from-stdin\n");
        assert!(!piped.interactive());
        assert_eq!(piped.read_stdin_line().unwrap(), "from-stdin");
    }
}
