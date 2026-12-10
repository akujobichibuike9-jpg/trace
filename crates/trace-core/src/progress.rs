//! Progress reporting and cancellation shared by every long-running engine.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Receives progress from an engine. All methods have no-op defaults.
///
/// `set_total` starts a new phase (position goes back to 0);
/// `set_position` is called often and should be cheap.
pub trait Progress {
    fn set_total(&self, _total: u64) {}
    fn set_position(&self, _position: u64) {}
    /// A short status line ("Reading MFT", "Copying /sdcard").
    fn message(&self, _msg: &str) {}
    /// Something went wrong but the job carries on (bad sector, unreadable file).
    fn warn(&self, _msg: &str) {}
    /// Engines check this regularly and stop early when it returns true.
    fn cancelled(&self) -> bool {
        false
    }
}

/// Progress sink that ignores everything.
pub struct NoProgress;
impl Progress for NoProgress {}

/// Cheap, clonable cancellation flag.
#[derive(Clone, Default, Debug)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Wraps another progress sink and maps a sub-task onto a slice of a
/// larger total, so nested engines can report into one bar.
pub struct Scaled<'a> {
    pub inner: &'a dyn Progress,
    pub base: u64,
    pub span: u64,
    total: std::sync::atomic::AtomicU64,
}

impl<'a> Scaled<'a> {
    pub fn new(inner: &'a dyn Progress, base: u64, span: u64) -> Self {
        Self {
            inner,
            base,
            span,
            total: 0.into(),
        }
    }
}

impl Progress for Scaled<'_> {
    fn set_total(&self, total: u64) {
        self.total.store(total, Ordering::Relaxed);
        self.inner.set_position(self.base);
    }
    fn set_position(&self, p: u64) {
        let t = self.total.load(Ordering::Relaxed).max(1);
        let v = self.base + ((p.min(t) as u128 * self.span as u128) / t as u128) as u64;
        self.inner.set_position(v);
    }
    fn message(&self, m: &str) {
        self.inner.message(m)
    }
    fn warn(&self, m: &str) {
        self.inner.warn(m)
    }
    fn cancelled(&self) -> bool {
        self.inner.cancelled()
    }
}
