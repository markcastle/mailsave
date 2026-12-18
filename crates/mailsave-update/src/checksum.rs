//! Checking a download against the release's `SHA256SUMS`.
//!
//! The publish job writes `SHA256SUMS` with `sha256sum`, one line per file:
//! `<64 hex digits>  <name>` (or `<hex> *<name>` in binary mode). The one-line
//! installers and `mailsave update` both refuse a download that does not
//! match it.

use sha2::{Digest, Sha256};

/// A file's expected checksum from `sha256sum` output, lower case, or
/// `None` when the file is not listed (or its line is malformed). The name
/// must match whole: `mailsave` does not match `mailsave-linux-x64`.
pub fn expected_sum(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        let file = file.trim().trim_start_matches('*');
        (file == name && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit())).then(|| hash.to_lowercase())
    })
}

/// The SHA-256 of `bytes` as 64 lower-case hex digits.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_files_are_read_the_way_sha256sum_writes_them() {
        let hash = sha256_hex(b"abc");
        assert_eq!(hash, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let sums = format!(
            "{}  other-file\n{}  mailsave-linux-x64\n{} *binary-mode\n",
            "0".repeat(64),
            hash.to_uppercase(),
            hash
        );
        assert_eq!(
            expected_sum(&sums, "mailsave-linux-x64").unwrap(),
            hash,
            "case does not matter"
        );
        assert_eq!(expected_sum(&sums, "binary-mode").unwrap(), hash);
        assert_eq!(expected_sum(&sums, "mailsave"), None, "a name must match whole");
        assert_eq!(
            expected_sum("tooshort  mailsave-linux-x64\n", "mailsave-linux-x64"),
            None
        );
        let not_hex = format!("{}  mailsave-linux-x64\n", "z".repeat(64));
        assert_eq!(expected_sum(&not_hex, "mailsave-linux-x64"), None);
        assert_eq!(expected_sum("no-space-at-all", "no-space-at-all"), None);
        assert_eq!(expected_sum("", "mailsave-linux-x64"), None);
    }
}
