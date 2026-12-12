//! Shared by the unit tests.

use std::{
    sync::{Mutex, MutexGuard},
    time::Duration,
};

/// How long a test waits for something it expects. A passing test moves on
/// as soon as it arrives; only a broken one waits this long.
pub(crate) const WAIT: Duration = Duration::from_secs(30);

static ENGINE_TURN: Mutex<()> = Mutex::new(());

/// Tests that start a fake engine take turns. Started all at once on a slow
/// machine, they would miss the engine start-up limit that they share with
/// real engines.
pub(crate) fn engine_turn() -> MutexGuard<'static, ()> {
    ENGINE_TURN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
