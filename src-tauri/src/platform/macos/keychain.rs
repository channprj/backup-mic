//! The transcription server's API key in the login Keychain, through Apple's `security` tool.
//!
//! The tool rather than the Security framework: this app is signed ad hoc, so every build is a
//! stranger to the Keychain and macOS would ask for the login password after each update. An
//! item the tool made stays readable through it.

use std::{
    io::Write as _,
    path::PathBuf,
    process::{Command, Stdio},
};

const SECURITY: &str = "/usr/bin/security";
const SERVICE: &str = "com.channprj.BackupMic";
/// The exit status `security` gives for an item that does not exist.
const NOT_FOUND: i32 = 44;

/// The Keychain is locked or refused, or the tool failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeychainError;

#[derive(Debug, Clone)]
pub struct Keychain {
    account: &'static str,
    /// Another keychain than the default one, which is the login Keychain.
    file: Option<PathBuf>,
}

impl Keychain {
    pub const fn login(account: &'static str) -> Self {
        Self {
            account,
            file: None,
        }
    }

    /// The saved key. One that is not shaped like a key was not saved by this app, and counts as
    /// none.
    pub fn read(&self) -> Result<Option<String>, KeychainError> {
        let output = self
            .command("find-generic-password")
            .arg("-w")
            .args(&self.file)
            .output()
            .map_err(|_| KeychainError)?;
        match output.status.code() {
            Some(0) => Ok(String::from_utf8(output.stdout)
                .ok()
                .map(|key| key.trim().to_owned())
                .filter(|key| is_key(key))),
            Some(NOT_FOUND) => Ok(None),
            _ => Err(KeychainError),
        }
    }

    /// Saves `key` in place of an earlier one.
    pub fn save(&self, key: &str) -> Result<(), KeychainError> {
        if !is_key(key) {
            return Err(KeychainError);
        }
        // Every process can read the arguments of another, so the key goes in on stdin.
        let mut child = Command::new(SECURITY)
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| KeychainError)?;
        let file = self
            .file
            .as_ref()
            .map(|file| format!(" \"{}\"", file.display()))
            .unwrap_or_default();
        let written = child.stdin.take().map(|mut stdin| {
            writeln!(
                stdin,
                "add-generic-password -U -s {SERVICE} -a {} -l \"Backup Mic API key\" -w {key}{file}",
                self.account
            )
        });
        let status = child.wait().map_err(|_| KeychainError)?;
        if matches!(written, Some(Ok(()))) && status.success() {
            Ok(())
        } else {
            Err(KeychainError)
        }
    }

    /// Removes the key. One that is already gone is fine.
    pub fn delete(&self) -> Result<(), KeychainError> {
        let output = self
            .command("delete-generic-password")
            .args(&self.file)
            .output()
            .map_err(|_| KeychainError)?;
        match output.status.code() {
            Some(0 | NOT_FOUND) => Ok(()),
            _ => Err(KeychainError),
        }
    }

    fn command(&self, action: &str) -> Command {
        let mut command = Command::new(SECURITY);
        command
            .args([action, "-s", SERVICE, "-a", self.account])
            .stdin(Stdio::null());
        command
    }
}

/// Whether `value` has the shape of an API key. It also keeps the value a single plain word in
/// the input of `security` and `curl`.
pub fn is_key(value: &str) -> bool {
    (20..=200).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// A keychain of its own in `directory`, so that tests stay away from the login Keychain.
#[cfg(test)]
pub fn throwaway(directory: &std::path::Path) -> Keychain {
    let file = directory.join("test.keychain-db");
    let made = Command::new(SECURITY)
        .args(["create-keychain", "-p", "test"])
        .arg(&file)
        .status();
    assert!(made.unwrap().success());
    Keychain {
        account: "example.test",
        file: Some(file),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "sk-example-AAAAAAAAAAAAAAAA_-";

    #[test]
    fn a_key_is_saved_replaced_and_deleted() {
        let directory = tempfile::tempdir().unwrap();
        let keychain = throwaway(directory.path());
        assert_eq!(keychain.read(), Ok(None));
        assert_eq!(keychain.delete(), Ok(()), "nothing to delete is fine");

        keychain.save(KEY).unwrap();
        assert_eq!(keychain.read().unwrap().as_deref(), Some(KEY));
        let next = KEY.replace('A', "B");
        keychain.save(&next).unwrap();
        assert_eq!(keychain.read().unwrap(), Some(next));

        keychain.delete().unwrap();
        assert_eq!(keychain.read(), Ok(None));
    }

    #[test]
    fn only_a_plain_word_reaches_the_tool() {
        let directory = tempfile::tempdir().unwrap();
        let keychain = Keychain {
            account: "example.test",
            file: Some(directory.path().join("missing.keychain-db")),
        };
        for refused in [
            "",
            "too-short",
            "sk-example-AAAAAAAAAAAA\ndelete-keychain",
            "sk-example-AAAAAAAAAAAA \"quoted\"",
            &"A".repeat(201),
        ] {
            assert!(!is_key(refused), "{refused:?}");
            assert_eq!(keychain.save(refused), Err(KeychainError));
        }
        assert!(is_key(KEY));
    }
}
