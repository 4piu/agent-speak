//! Shared by the unit tests.

#[cfg(unix)]
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// How long a test waits for something it expects. A passing test moves on
/// as soon as it arrives; only a broken one waits this long.
pub(crate) const WAIT: Duration = Duration::from_secs(30);

#[cfg(unix)]
static ENGINE_TURN: Mutex<()> = Mutex::new(());

/// Tests that start a fake engine take turns. Started all at once on a slow
/// machine, they would miss the engine start-up limit that they share with
/// real engines.
#[cfg(unix)]
pub(crate) fn engine_turn() -> MutexGuard<'static, ()> {
    ENGINE_TURN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The Python that fake engines run on, started once before any of them.
/// On a fresh macOS machine `/usr/bin/python3` takes seconds to start the
/// first time, more than the engine start-up limit allows.
#[cfg(unix)]
pub(crate) fn python() -> Option<&'static str> {
    static PYTHON: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *PYTHON.get_or_init(|| {
        let path = [
            "/usr/bin/python3",
            "/usr/local/bin/python3",
            "/opt/homebrew/bin/python3",
        ]
        .into_iter()
        .find(|path| std::path::Path::new(path).is_file())?;
        // The modules the fake engines import, so they're warm too.
        let _ = std::process::Command::new(path)
            .args(["-c", "import hashlib, json, os, struct, sys, time"])
            .status();
        Some(path)
    })
}
