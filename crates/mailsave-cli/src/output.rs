//! Where a command's answer goes, in words or as JSON.
//!
//! Every command reports through [`Output`], so `--json` works the same
//! everywhere (spec CLI-2): with it, standard output carries exactly one
//! JSON object per command, and nothing else; without it, standard output
//! carries sentences for people. Problems always go to standard error in
//! words, and with `--json` they are in the object as well, so a script
//! never has to read standard error.

use crate::exit::Exit;
use serde_json::{Map, Value};
use std::io::Write;

/// The streams a command writes to, and whether it was asked for JSON.
pub struct Output<'a> {
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
    json: bool,
    /// True while a line drawn with [`Output::live`] is unfinished.
    live_line: bool,
}

impl<'a> Output<'a> {
    /// Output to `out` and `err`, as JSON when `json` is set.
    pub fn new(out: &'a mut dyn Write, err: &'a mut dyn Write, json: bool) -> Self {
        Self {
            out,
            err,
            json,
            live_line: false,
        }
    }

    /// A line of progress for a person ("Updating..."). Left out with
    /// `--json`, where only the final object is printed.
    pub fn progress(&mut self, line: &str) {
        if !self.json {
            // A closed pipe (`| head`) is not a reason to stop the work.
            let _ = writeln!(self.out, "{line}");
        }
    }

    /// A line for a person about work in progress, on standard error so
    /// that standard output holds only the result. Left out with `--json`.
    pub fn status(&mut self, line: &str) {
        if !self.json {
            self.end_live();
            let _ = writeln!(self.err, "{line}");
        }
    }

    /// Draws `text` on one line of standard error, replacing what was
    /// drawn there before. For a terminal only; left out with `--json`.
    pub fn live(&mut self, text: &str) {
        if !self.json {
            // Carriage return, the text, then "erase to end of line".
            let _ = write!(self.err, "\r{text}\x1b[K");
            let _ = self.err.flush();
            self.live_line = true;
        }
    }

    /// Ends a line drawn with [`Output::live`], so that what follows starts
    /// on a line of its own.
    pub fn end_live(&mut self) {
        if self.live_line {
            self.live_line = false;
            let _ = writeln!(self.err);
        }
    }

    /// Whether `--json` was given.
    pub fn is_json(&self) -> bool {
        self.json
    }

    /// Finishes a command with its [`Reply`].
    pub fn reply(&mut self, command: &str, reply: Reply) -> Exit {
        self.finish(command, reply.exit, &reply.text, reply.fields)
    }

    /// The command's outcome: `sentence` for a person, or `fields` (plus
    /// `command` and `status`) as one JSON object. Failures also go to
    /// standard error in words.
    pub fn finish(&mut self, command: &str, exit: Exit, sentence: &str, mut fields: Map<String, Value>) -> Exit {
        self.end_live();
        if exit == Exit::Failed || exit == Exit::NeedsAttention {
            let _ = writeln!(self.err, "{sentence}");
        }
        if self.json {
            fields.insert("command".into(), Value::from(command));
            fields.insert("status".into(), Value::from(exit.status()));
            if exit == Exit::Failed || exit == Exit::NeedsAttention {
                fields.insert("error".into(), Value::from(sentence));
            }
            let _ = writeln!(self.out, "{}", Value::Object(fields));
        } else if exit == Exit::Success || exit == Exit::Warnings {
            let _ = writeln!(self.out, "{sentence}");
        }
        exit
    }
}

/// What a command has to say when it is done: how it ended, the text for a
/// person, and the fields of the JSON object.
pub struct Reply {
    /// How the command ended.
    pub exit: Exit,
    /// The text for a person. It goes to standard output when the command
    /// worked (with or without warnings) and to standard error otherwise.
    pub text: String,
    /// The fields of the `--json` object, besides `command`, `status` and
    /// `error`.
    pub fields: Map<String, Value>,
}

impl Reply {
    /// A reply that ended as `exit` says.
    pub fn new(exit: Exit, text: impl Into<String>) -> Self {
        Self {
            exit,
            text: text.into(),
            fields: Map::new(),
        }
    }

    /// The command failed.
    pub fn failed(text: impl Into<String>) -> Self {
        Self::new(Exit::Failed, text)
    }

    /// The command needs a person to decide or provide something.
    pub fn needs_attention(text: impl Into<String>) -> Self {
        Self::new(Exit::NeedsAttention, text)
    }

    /// Adds a field to the JSON object. A value that cannot be turned into
    /// JSON is left out; the reports the engine returns always can.
    pub fn with(mut self, name: &str, value: impl serde::Serialize) -> Self {
        if let Ok(value) = serde_json::to_value(value) {
            self.fields.insert(name.to_owned(), value);
        }
        self
    }

    /// How the command ended.
    pub fn exit(&self) -> Exit {
        self.exit
    }

    /// The text for a person.
    pub fn text(&self) -> String {
        self.text.clone()
    }

    /// The same fields, with another ending and other words. For a command
    /// made of several steps, which has to sum them up.
    pub fn retitled(mut self, exit: Exit, text: impl Into<String>) -> Self {
        self.exit = exit;
        self.text = text.into();
        self
    }

    /// Moves every field under one field called `name`, so that the fields
    /// of two steps of one command cannot collide.
    pub fn nested_under(mut self, name: &str) -> Self {
        let fields = std::mem::take(&mut self.fields);
        self.fields.insert(name.to_owned(), Value::Object(fields));
        self
    }

    /// Adds the fields of `other`. The ending and the text stay this
    /// reply's own.
    pub fn merged(mut self, other: Reply) -> Self {
        self.fields.extend(other.fields);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(json: bool, exit: Exit) -> (String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut output = Output::new(&mut out, &mut err, json);
        output.progress("Working...");
        let mut fields = Map::new();
        fields.insert("current".into(), Value::from("0.1.0"));
        assert_eq!(output.finish("update", exit, "Done.", fields), exit);
        (String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn people_get_sentences_and_problems_on_standard_error() {
        assert_eq!(run(false, Exit::Success), ("Working...\nDone.\n".into(), String::new()));
        assert_eq!(run(false, Exit::Failed), ("Working...\n".into(), "Done.\n".into()));
    }

    #[test]
    fn status_and_live_lines_go_to_standard_error_and_are_left_out_of_json() {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut output = Output::new(&mut out, &mut err, false);
        assert!(!output.is_json());
        output.live("1 of 3");
        output.live("2 of 3");
        output.status("Checking...");
        output.live("3 of 3");
        output.finish("backup", Exit::Success, "Done.", Map::new());
        assert_eq!(String::from_utf8(out).unwrap(), "Done.\n");
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "\r1 of 3\x1b[K\r2 of 3\x1b[K\nChecking...\n\r3 of 3\x1b[K\n"
        );

        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut output = Output::new(&mut out, &mut err, true);
        output.live("1 of 3");
        output.status("Checking...");
        output.end_live();
        output.finish("backup", Exit::Success, "Done.", Map::new());
        assert!(err.is_empty());
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 1);
    }

    #[test]
    fn the_steps_of_one_command_keep_their_fields_apart() {
        let backup = Reply::new(Exit::Warnings, "Backed up.").with("job", 1);
        let restore = Reply::new(Exit::Success, "Restored.").with("job", 2);
        assert_eq!(
            (backup.exit(), backup.text()),
            (Exit::Warnings, "Backed up.".to_owned())
        );
        let both = restore
            .retitled(Exit::Warnings, "Migrated.")
            .nested_under("restore")
            .merged(backup.nested_under("backup"));
        assert_eq!((both.exit(), both.text()), (Exit::Warnings, "Migrated.".to_owned()));
        assert_eq!(
            Value::Object(both.fields),
            serde_json::json!({"restore": {"job": 2}, "backup": {"job": 1}})
        );
    }

    #[test]
    fn scripts_get_one_json_object_and_nothing_else() {
        let (out, err) = run(true, Exit::Success);
        assert!(err.is_empty());
        let value: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["command"], "update");
        assert_eq!(value["status"], "ok");
        assert_eq!(value["current"], "0.1.0");
        assert!(value.get("error").is_none());

        let (out, err) = run(true, Exit::NeedsAttention);
        assert_eq!(err, "Done.\n");
        let value: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["status"], "needs_attention");
        assert_eq!(value["error"], "Done.");
        assert_eq!(out.lines().count(), 1);
    }
}
