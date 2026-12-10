//! Read-only surface scan: times every block of a drive (or an even sample
//! of blocks) and classifies its read speed, for a heat map. Slow blocks
//! are the early sign of a failing disk; unreadable blocks are bad sectors.

use serde::{Deserialize, Serialize};
use std::time::Instant;
use trace_core::Progress;
use trace_disk::Source;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speed {
    Fast,
    Normal,
    Slow,
    VerySlow,
    Unreadable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Block {
    pub offset: u64,
    pub length: u64,
    /// Read time in milliseconds.
    pub ms: f64,
    pub speed: Speed,
}

#[derive(Debug, Clone)]
pub struct SurfaceOptions {
    /// Read only this many blocks spread evenly across the drive (quick
    /// scan); `None` reads everything.
    pub samples: Option<u64>,
    pub block_size: u64,
    /// Thresholds in ms per block: fast < normal < slow < very slow.
    pub fast_ms: f64,
    pub normal_ms: f64,
    pub slow_ms: f64,
}

impl Default for SurfaceOptions {
    fn default() -> Self {
        Self {
            samples: None,
            block_size: 1 << 20,
            fast_ms: 25.0,
            normal_ms: 80.0,
            slow_ms: 300.0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SurfaceSummary {
    pub size: u64,
    pub blocks: u64,
    pub bytes_read: u64,
    pub fast: u64,
    pub normal: u64,
    pub slow: u64,
    pub very_slow: u64,
    pub unreadable: u64,
    pub mb_per_sec: f64,
    pub seconds: f64,
    pub cancelled: bool,
}

pub fn scan(
    src: &dyn Source,
    opts: &SurfaceOptions,
    progress: &dyn Progress,
    on_block: &mut dyn FnMut(&Block),
) -> SurfaceSummary {
    let size = src.size();
    let bs = opts.block_size.max(4096);
    let total_blocks = size.div_ceil(bs);
    let offsets: Box<dyn Iterator<Item = u64>> = match opts.samples {
        Some(n) if n > 0 && n < total_blocks => {
            let step = total_blocks as f64 / n as f64;
            Box::new((0..n).map(move |i| ((i as f64 * step) as u64) * bs))
        }
        _ => Box::new((0..total_blocks).map(move |i| i * bs)),
    };
    let count = opts
        .samples
        .filter(|&n| n > 0 && n < total_blocks)
        .unwrap_or(total_blocks);
    progress.set_total(count);
    progress.message(&format!(
        "Surface scan of {} ({} blocks)",
        src.name(),
        count
    ));
    let mut s = SurfaceSummary {
        size,
        ..Default::default()
    };
    let mut buf = vec![0u8; bs as usize];
    let started = Instant::now();
    let mut read_time = 0f64;
    for (i, off) in offsets.enumerate() {
        if progress.cancelled() {
            s.cancelled = true;
            break;
        }
        let len = bs.min(size - off) as usize;
        let t = Instant::now();
        let ok = src.read_exact_at(off, &mut buf[..len]).is_ok();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let speed = if !ok {
            progress.warn(&format!("unreadable block at byte {off}"));
            Speed::Unreadable
        } else {
            // Normalise to a 1 MiB block so thresholds hold for any size.
            let per_mib = ms * (1 << 20) as f64 / len.max(1) as f64;
            if per_mib < opts.fast_ms {
                Speed::Fast
            } else if per_mib < opts.normal_ms {
                Speed::Normal
            } else if per_mib < opts.slow_ms {
                Speed::Slow
            } else {
                Speed::VerySlow
            }
        };
        match speed {
            Speed::Fast => s.fast += 1,
            Speed::Normal => s.normal += 1,
            Speed::Slow => s.slow += 1,
            Speed::VerySlow => s.very_slow += 1,
            Speed::Unreadable => s.unreadable += 1,
        }
        if ok {
            s.bytes_read += len as u64;
            read_time += ms;
        }
        s.blocks += 1;
        on_block(&Block {
            offset: off,
            length: len as u64,
            ms,
            speed,
        });
        progress.set_position(i as u64 + 1);
    }
    s.seconds = started.elapsed().as_secs_f64();
    s.mb_per_sec = if read_time > 0.0 {
        s.bytes_read as f64 / 1e6 / (read_time / 1000.0)
    } else {
        0.0
    };
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use trace_core::NoProgress;
    use trace_disk::MemSource;

    #[test]
    fn samples_spread_across_the_source() {
        let src = MemSource::new(vec![1u8; 64 << 20], "m");
        let mut offs = vec![];
        let s = scan(
            &src,
            &SurfaceOptions {
                samples: Some(8),
                ..Default::default()
            },
            &NoProgress,
            &mut |b| offs.push(b.offset),
        );
        assert_eq!(s.blocks, 8);
        assert_eq!(offs, (0..8).map(|i| i * (8 << 20)).collect::<Vec<u64>>());
        assert_eq!(s.unreadable, 0);
    }
}
