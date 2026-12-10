//! Phones.
//!
//! * [`android`]: ADB extraction (logical, full file system with root,
//!   userdata partition image with root).
//! * [`ios`]: device listing, pairing and full backups with libimobiledevice.
//! * [`backup`]: reading iTunes / Finder / Apple Devices backups, including
//!   encrypted ones.
//! * [`parsers`]: turning extracted files into messages, calls, contacts,
//!   locations, web history, photos and notes, live and deleted.
//!
//! Trace does not bypass passcodes or device encryption.

pub mod android;
pub mod backup;
mod crypto;
pub mod ios;
pub mod parsers;
pub mod tools;

pub use parsers::{analyze_tree, AnalyzeOptions, AnalyzeStats};
