//! Cooperative cancellation shared by the worker threads and the long-running engine calls.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Hands out tokens; `cancel_all` cancels every token issued so far (a new generation starts).
#[derive(Debug, Clone, Default)]
pub struct CancelSource {
    generation: Arc<AtomicU64>,
}

impl CancelSource {
    pub fn new() -> Self {
        Self::default()
    }

    /// A token that stays live until the next `cancel_all` (or `next_token`, if `supersede`).
    pub fn token(&self) -> CancelToken {
        CancelToken {
            generation: Arc::clone(&self.generation),
            issued_at: self.generation.load(Ordering::Acquire),
        }
    }

    /// Cancels every outstanding token and returns a fresh one: use it when a newer request
    /// makes all older ones pointless (the user picked another commit, file or tab).
    pub fn supersede(&self) -> CancelToken {
        let issued_at = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        CancelToken {
            generation: Arc::clone(&self.generation),
            issued_at,
        }
    }

    pub fn cancel_all(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Clone)]
pub struct CancelToken {
    generation: Arc<AtomicU64>,
    issued_at: u64,
}

impl CancelToken {
    /// A token that is never cancelled (CLI use, tests).
    pub fn never() -> Self {
        Self {
            generation: Arc::new(AtomicU64::new(0)),
            issued_at: 0,
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.generation.load(Ordering::Acquire) != self.issued_at
    }

    /// The generation this token was issued in; newer requests have larger ids.
    pub fn id(&self) -> u64 {
        self.issued_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supersede_cancels_older_tokens_only() {
        let src = CancelSource::new();
        let a = src.token();
        let b = src.supersede();
        assert!(a.is_cancelled());
        assert!(!b.is_cancelled());
        assert!(b.id() > a.id());
        src.cancel_all();
        assert!(b.is_cancelled());
        assert!(!CancelToken::never().is_cancelled());
    }
}
