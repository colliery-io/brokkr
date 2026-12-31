/*
 * Copyright (c) 2025-2026 Dylan Storey
 * Licensed under the Elastic License 2.0.
 * See LICENSE file in the project root for full license text.
 */

//! Configuration file watcher for hot-reload support.
//!
//! This module provides functionality to watch for changes to the broker's configuration
//! file and trigger configuration reloads automatically.

use brokkr_utils::config::ReloadableConfig;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::Path;
use std::time::Duration;
use tracing::{debug, error, info, warn};

/// Configuration for the file watcher.
#[derive(Debug, Clone)]
pub struct ConfigWatcherConfig {
    /// Path to the configuration file to watch.
    pub config_file_path: String,
    /// Debounce duration to prevent rapid successive reloads.
    pub debounce_duration: Duration,
    /// Whether the watcher is enabled.
    pub enabled: bool,
}

impl Default for ConfigWatcherConfig {
    fn default() -> Self {
        Self {
            config_file_path: String::new(),
            debounce_duration: Duration::from_secs(5),
            enabled: true,
        }
    }
}

impl ConfigWatcherConfig {
    /// Creates a new ConfigWatcherConfig from environment variables.
    ///
    /// Looks for BROKKR_CONFIG_FILE environment variable to determine the config file path.
    /// If not set, returns None (watcher disabled).
    pub fn from_environment() -> Option<Self> {
        // Check if config file path is specified
        let config_file_path = match std::env::var("BROKKR_CONFIG_FILE") {
            Ok(path) if !path.is_empty() => path,
            _ => {
                debug!("BROKKR_CONFIG_FILE not set, config file watcher disabled");
                return None;
            }
        };

        // Verify the file exists
        if !Path::new(&config_file_path).exists() {
            warn!(
                "Config file '{}' does not exist, config file watcher disabled",
                config_file_path
            );
            return None;
        }

        // Check if watcher is explicitly disabled
        let enabled = std::env::var("BROKKR_CONFIG_WATCHER_ENABLED")
            .map(|v| v.to_lowercase() != "false" && v != "0")
            .unwrap_or(true);

        if !enabled {
            info!("Config file watcher explicitly disabled via environment variable");
            return None;
        }

        // Get debounce duration from environment (in seconds)
        let debounce_secs = std::env::var("BROKKR_CONFIG_WATCHER_DEBOUNCE_SECONDS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5);

        Some(Self {
            config_file_path,
            debounce_duration: Duration::from_secs(debounce_secs),
            enabled: true,
        })
    }
}

/// Starts the configuration file watcher as a background task.
///
/// This function spawns a tokio task that watches for changes to the specified
/// configuration file and triggers configuration reloads with debouncing.
///
/// # Arguments
///
/// * `config` - The ReloadableConfig instance to reload on changes.
/// * `watcher_config` - Configuration for the watcher.
///
/// # Returns
///
/// A handle to the spawned task, or None if the watcher couldn't be started.
pub fn start_config_watcher(
    config: ReloadableConfig,
    watcher_config: ConfigWatcherConfig,
) -> Option<tokio::task::JoinHandle<()>> {
    if !watcher_config.enabled {
        info!("Config file watcher is disabled");
        return None;
    }

    info!(
        "Starting config file watcher for '{}' with {}s debounce",
        watcher_config.config_file_path,
        watcher_config.debounce_duration.as_secs()
    );

    let handle = tokio::spawn(async move {
        if let Err(e) = run_config_watcher(config, watcher_config).await {
            error!("Config file watcher error: {}", e);
        }
    });

    Some(handle)
}

/// Internal function that runs the configuration file watcher loop.
async fn run_config_watcher(
    config: ReloadableConfig,
    watcher_config: ConfigWatcherConfig,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let config_path = watcher_config.config_file_path.clone();
    let debounce_duration = watcher_config.debounce_duration;

    // A **tokio** channel, not `std::sync::mpsc` (BROKKR-T-0292).
    //
    // This loop runs inside `tokio::spawn`, so it must never block the worker
    // thread. It previously used `std::sync::mpsc` and `recv_timeout`, which
    // blocks for up to 60s at a time, forever — starving the runtime. On a
    // container with few worker threads that stops axum being scheduled at all:
    // the process stays up, never binds, and the liveness probe kills it in a
    // loop.
    //
    // It went unnoticed because the watcher only starts when
    // BROKKR_CONFIG_FILE is set, and until this ticket no chart install ever
    // set it — so this code had never run outside a unit test.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();

    // Create a file watcher
    let mut watcher: RecommendedWatcher =
        notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
            if let Ok(event) = res {
                // Only send for modify/create events
                if event.kind.is_modify() || event.kind.is_create() {
                    let _ = tx.send(());
                }
            }
        })?;

    // Watch the config file's parent directory (some editors replace files atomically)
    let config_path_ref = Path::new(&config_path);
    let watch_path = config_path_ref.parent().unwrap_or(config_path_ref);

    watcher.watch(watch_path, RecursiveMode::NonRecursive)?;

    info!("Config file watcher started for '{}'", config_path);

    // Process events
    loop {
        // Await with a timeout instead of blocking: an idle tick just loops.
        match tokio::time::timeout(Duration::from_secs(60), rx.recv()).await {
            Ok(Some(())) => {
                // Wait for the debounce period to catch rapid successive
                // changes, then drop their events: the reload below reads the
                // file after all of them. Each later event must cause a reload.
                // An event that is ignored here is a change that the broker
                // never applies (BROKKR-T-0437).
                tokio::time::sleep(debounce_duration).await;
                while rx.try_recv().is_ok() {}

                debug!("Config file change detected, reloading...");
                match config.reload() {
                    Ok(changes) => {
                        if changes.is_empty() {
                            debug!("Config file changed but no configuration changes detected");
                        } else {
                            info!(
                                "Config file watcher triggered configuration reload with {} change(s):",
                                changes.len()
                            );
                            for change in &changes {
                                info!(
                                    "  - {}: '{}' -> '{}'",
                                    change.key, change.old_value, change.new_value
                                );
                            }
                        }
                    }
                    Err(e) => {
                        error!("Failed to reload configuration from file change: {}", e);
                    }
                }
            }
            Err(_elapsed) => {
                // No events in this window; keep watching.
                continue;
            }
            Ok(None) => {
                warn!("Config file watcher channel disconnected");
                break;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;

    #[test]
    fn test_config_watcher_config_default() {
        let config = ConfigWatcherConfig::default();
        assert!(config.config_file_path.is_empty());
        assert_eq!(config.debounce_duration, Duration::from_secs(5));
        assert!(config.enabled);
    }

    #[test]
    #[serial(config_watcher_env)]
    fn test_config_from_environment_no_file() {
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::remove_var("BROKKR_CONFIG_FILE") };
        let config = ConfigWatcherConfig::from_environment();
        assert!(config.is_none());
    }

    #[test]
    #[serial(config_watcher_env)]
    fn test_config_from_environment_reads_each_variable() {
        // The file must exist: a missing file disables the watcher also.
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_str().unwrap();
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe {
            std::env::set_var("BROKKR_CONFIG_FILE", path);
            std::env::set_var("BROKKR_CONFIG_WATCHER_DEBOUNCE_SECONDS", "7");
        }
        let enabled = ConfigWatcherConfig::from_environment();
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("BROKKR_CONFIG_WATCHER_ENABLED", "false") };
        let disabled = ConfigWatcherConfig::from_environment();
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe {
            std::env::remove_var("BROKKR_CONFIG_FILE");
            std::env::remove_var("BROKKR_CONFIG_WATCHER_DEBOUNCE_SECONDS");
            std::env::remove_var("BROKKR_CONFIG_WATCHER_ENABLED");
        }

        let enabled = enabled.expect("the watcher is enabled");
        assert_eq!(enabled.config_file_path, path);
        assert_eq!(enabled.debounce_duration, Duration::from_secs(7));
        assert!(disabled.is_none());
    }

    /// Replaces the file in one step, so that a reload cannot read a part of it.
    fn write_config(path: &Path, max_age_seconds: u64) {
        let next = path.with_extension("next");
        std::fs::write(
            &next,
            format!("[cors]\nmax_age_seconds = {max_age_seconds}\n"),
        )
        .unwrap();
        std::fs::rename(&next, path).unwrap();
    }

    /// A running watcher on a file of its own.
    struct Watched {
        dir: tempfile::TempDir,
        config: ReloadableConfig,
        task: tokio::task::JoinHandle<()>,
    }

    impl Watched {
        /// Starts the watcher, and returns after its first reload: the value
        /// of the config is then 200.
        async fn start(debounce: Duration) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("brokkr.toml");
            write_config(&path, 100);
            let file = path.to_str().unwrap().to_string();
            let config = ReloadableConfig::new(Some(file.clone())).unwrap();
            assert_eq!(config.cors_max_age_seconds(), 100);
            let task = start_config_watcher(
                config.clone(),
                ConfigWatcherConfig {
                    config_file_path: file,
                    debounce_duration: debounce,
                    enabled: true,
                },
            )
            .expect("the watcher starts");
            let watched = Self { dir, config, task };

            // The watcher gives no signal when it is ready, and it does not see
            // a change from before that. So write again until the reload.
            for _ in 0..50 {
                write_config(&watched.path(), 200);
                tokio::time::sleep(Duration::from_millis(200)).await;
                if watched.config.cors_max_age_seconds() == 200 {
                    break;
                }
            }
            assert_eq!(watched.config.cors_max_age_seconds(), 200);
            // Let the events of the last writes pass.
            tokio::time::sleep(debounce * 3).await;
            watched
        }

        fn path(&self) -> std::path::PathBuf {
            self.dir.path().join("brokkr.toml")
        }

        async fn wait_for(&self, max_age_seconds: u64) {
            for _ in 0..500 {
                if self.config.cors_max_age_seconds() == max_age_seconds {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!(
                "the config has {} after 10 s, not {max_age_seconds}",
                self.config.cors_max_age_seconds()
            );
        }
    }

    impl Drop for Watched {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    #[tokio::test]
    async fn test_watcher_reloads_the_config_when_the_file_changes() {
        let watched = Watched::start(Duration::from_millis(50)).await;
        write_config(&watched.path(), 300);
        watched.wait_for(300).await;
    }

    #[tokio::test]
    async fn test_watcher_applies_a_change_soon_after_a_reload() {
        // The second change comes less than one debounce time after the reload
        // of the first. No later event tells the watcher about it.
        let watched = Watched::start(Duration::from_millis(500)).await;
        write_config(&watched.path(), 300);
        watched.wait_for(300).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        write_config(&watched.path(), 400);
        watched.wait_for(400).await;
    }

    #[tokio::test]
    async fn test_watcher_continues_after_a_malformed_file() {
        let log = tempfile::NamedTempFile::new().unwrap();
        let _subscriber = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(log.reopen().unwrap()))
                .finish(),
        );
        let watched = Watched::start(Duration::from_millis(50)).await;

        std::fs::write(watched.path(), "[cors\nmax_age_seconds = 300\n").unwrap();
        let mut logged = String::new();
        for _ in 0..500 {
            logged = std::fs::read_to_string(log.path()).unwrap();
            if logged.contains("Failed to reload configuration") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            logged.contains("Failed to reload configuration"),
            "{logged}"
        );
        assert_eq!(watched.config.cors_max_age_seconds(), 200);

        write_config(&watched.path(), 400);
        watched.wait_for(400).await;
    }

    #[tokio::test]
    async fn test_disabled_watcher_does_not_start() {
        let config = ReloadableConfig::new(None).unwrap();
        let watcher_config = ConfigWatcherConfig {
            enabled: false,
            ..Default::default()
        };
        assert!(start_config_watcher(config, watcher_config).is_none());
    }
}
