//! Shared foundations for Trace: the evidence model, hashing, cases with a
//! hash-chained audit log, progress reporting and the HTML report.

pub mod case;
pub mod evidence;
pub mod hash;
pub mod progress;
pub mod report;
pub mod time;

pub use case::{AuditEntry, Case, CaseInfo};
pub use evidence::{EvidenceItem, FileRef, ItemKind, ItemState, Provenance};
pub use hash::Digests;
pub use progress::{CancelToken, NoProgress, Progress};

/// Version of the Trace engines, recorded in every case.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
