/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! The error of a command, and the exit code that `main` gives for it.
//!
//! A command does not exit the process. It returns a [`CliError`], and `main`
//! prints the message and maps the kind to the exit code (BROKKR-A-0015).

/// The exit code of a failure or an error.
pub const EXIT_FAILED: u8 = 1;

/// The exit code when a wait times out, as `timeout(1)` uses.
pub const EXIT_TIMED_OUT: u8 = 124;

/// Why a command did not succeed. The message has no `error: ` prefix:
/// `main` adds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliError {
    /// The target failed, or an error stopped the command.
    Failed(String),
    /// The timeout of a wait ended first. The target is not changed.
    TimedOut(String),
}

impl CliError {
    pub fn message(&self) -> &str {
        match self {
            CliError::Failed(message) | CliError::TimedOut(message) => message,
        }
    }

    /// The exit code of the process (BROKKR-A-0015): 1 for a failure or an
    /// error, 124 for a timeout. Clap gives 2 for a usage error before a
    /// command runs.
    pub fn exit_code(&self) -> u8 {
        match self {
            CliError::Failed(_) => EXIT_FAILED,
            CliError::TimedOut(_) => EXIT_TIMED_OUT,
        }
    }
}

impl From<String> for CliError {
    fn from(message: String) -> Self {
        CliError::Failed(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_exits_1_and_a_timeout_exits_124() {
        assert_eq!(CliError::Failed("x".into()).exit_code(), 1);
        assert_eq!(CliError::TimedOut("x".into()).exit_code(), 124);
    }

    #[test]
    fn a_string_error_is_a_failure_with_the_same_message() {
        let error = CliError::from("no stack \"web\"".to_string());
        assert_eq!(error, CliError::Failed("no stack \"web\"".into()));
        assert_eq!(error.message(), "no stack \"web\"");
    }
}
