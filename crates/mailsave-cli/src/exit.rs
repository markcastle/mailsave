//! The exit codes every `mailsave` command uses (spec CLI-2).
//!
//! Scripts depend on these, so they never change meaning:
//!
//! | Code | Meaning |
//! | --- | --- |
//! | 0 | It worked. |
//! | 1 | It finished, with warnings worth reading. |
//! | 2 | It failed. Nothing was changed that the message does not mention. A command that was not understood is also 2. |
//! | 3 | It needs you: something only a person can sort out, such as reinstalling or choosing. |

/// How a command ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// It worked.
    Success,
    /// It finished, with warnings.
    Warnings,
    /// It failed.
    Failed,
    /// A person needs to act.
    NeedsAttention,
}

impl Exit {
    /// The number the process exits with.
    pub fn code(self) -> u8 {
        match self {
            Exit::Success => 0,
            Exit::Warnings => 1,
            Exit::Failed => 2,
            Exit::NeedsAttention => 3,
        }
    }

    /// The word for this outcome in `--json` output.
    pub fn status(self) -> &'static str {
        match self {
            Exit::Success => "ok",
            Exit::Warnings => "warnings",
            Exit::Failed => "failed",
            Exit::NeedsAttention => "needs_attention",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_codes_are_the_ones_scripts_rely_on() {
        let all = [Exit::Success, Exit::Warnings, Exit::Failed, Exit::NeedsAttention];
        let codes: Vec<u8> = all.iter().map(|e| e.code()).collect();
        assert_eq!(codes, [0, 1, 2, 3]);
        let words: Vec<&str> = all.iter().map(|e| e.status()).collect();
        assert_eq!(words, ["ok", "warnings", "failed", "needs_attention"]);
    }
}
