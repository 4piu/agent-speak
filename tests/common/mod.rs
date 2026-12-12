//! Shared by the integration tests.

use std::time::Duration;

/// How long a test waits for something it expects. A passing test moves on
/// as soon as it arrives; only a broken one waits this long.
pub const WAIT: Duration = Duration::from_secs(30);
