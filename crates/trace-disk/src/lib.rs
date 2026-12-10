//! Sources of raw bytes (disk images, physical drives, memory) and what
//! sits on them: partition tables, file system types, plus hashed imaging.
//!
//! Every source is **read-only**: nothing in this crate opens anything for
//! writing except the destination of an image.

mod drives;
mod image;
mod partition;
mod source;

pub use drives::{list_drives, DriveInfo};
pub use image::{image_to_file, ImageResult};
pub use partition::{detect_fs, partitions, FsKind, Partition, Scheme};
pub use source::{open_shared, open_source, FileSource, MemSource, Source, SubSource};
