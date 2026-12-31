/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

pub mod config;
pub mod logging;
pub mod telemetry;

pub use config::{ResolvedTelemetry, Settings, Telemetry};
pub use logging::BrokkrLogger;

/// One lock for the tests that read the process environment, set an
/// environment variable, or move the logger's global level. Cargo runs the
/// tests of a crate in parallel in one process, so without it a reload in one
/// test sees the environment or the level of another (BROKKR-T-0378).
#[cfg(test)]
pub(crate) mod test_lock {
    use std::sync::{Mutex, MutexGuard};

    static LOCK: Mutex<()> = Mutex::new(());

    pub(crate) fn guard() -> MutexGuard<'static, ()> {
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Runs one test again in a process of its own (BROKKR-T-0436).
///
/// The logger and the `tracing` subscriber are global to the process, and they
/// write past the capture of the test harness. So a test that installs one, or
/// reads its output, runs its body in a child process.
#[cfg(test)]
pub(crate) mod child_process {
    use std::process::{Command, Output};

    const CHILD: &str = "BROKKR_TEST_CHILD";

    /// True in the child process.
    pub(crate) fn is_child() -> bool {
        std::env::var_os(CHILD).is_some()
    }

    /// Runs the test `name` (its full path) in a child process and gives the
    /// output. `rust_log` is the `RUST_LOG` of the child.
    pub(crate) fn run(name: &str, rust_log: Option<&str>) -> Output {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([name, "--exact", "--nocapture"])
            .env(CHILD, "1")
            .env_remove("RUST_LOG");
        if let Some(rust_log) = rust_log {
            command.env("RUST_LOG", rust_log);
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            // With a wrong name the child runs no test and is a success.
            output.status.success() && stdout.contains("1 passed"),
            "the child process failed:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }
}
