//! Points in time.

#![forbid(unsafe_code)]

use std::time::{Duration, Instant, SystemTime};

/// Milliseconds since 1970, which other processes understand too.
pub(crate) fn now_ms() -> u64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The moment at which to give up.
#[derive(Clone, Copy, Debug)]
pub struct Deadline(Option<Instant>);

impl Deadline {
    /// This far from now.
    #[must_use]
    pub fn after(limit: Duration) -> Self {
        // A time too far away to be written down is as good as none.
        Self(Instant::now().checked_add(limit))
    }

    /// Never.
    #[must_use]
    pub const fn never() -> Self {
        Self(None)
    }

    /// The time left, but at most `longest`. `None` once it has passed.
    pub(crate) fn left(self, longest: Duration) -> Option<Duration> {
        let left = self
            .0
            .map_or(longest, |end| end.saturating_duration_since(Instant::now()));
        (!left.is_zero()).then(|| left.min(longest))
    }
}
