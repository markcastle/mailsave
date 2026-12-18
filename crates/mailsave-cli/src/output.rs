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
}

impl<'a> Output<'a> {
    /// Output to `out` and `err`, as JSON when `json` is set.
    pub fn new(out: &'a mut dyn Write, err: &'a mut dyn Write, json: bool) -> Self {
        Self { out, err, json }
    }

    /// A line of progress for a person ("Updating..."). Left out with
    /// `--json`, where only the final object is printed.
    pub fn progress(&mut self, line: &str) {
        if !self.json {
            // A closed pipe (`| head`) is not a reason to stop the work.
            let _ = writeln!(self.out, "{line}");
        }
    }

    /// The command's outcome: `sentence` for a person, or `fields` (plus
    /// `command` and `status`) as one JSON object. Failures also go to
    /// standard error in words.
    pub fn finish(&mut self, command: &str, exit: Exit, sentence: &str, mut fields: Map<String, Value>) -> Exit {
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
