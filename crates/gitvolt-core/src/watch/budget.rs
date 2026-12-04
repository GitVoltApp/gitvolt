//! How many folders the watches may take. On Linux, `fs.inotify.max_user_watches` is one
//! budget for every program of the user's: GitVolt takes at most half of it, all its
//! repositories together, each holding a `Lease` on what it watches. Elsewhere (FSEvents,
//! ReadDirectoryChangesW) there is no such limit: `MAX_FLAT_DIRS` per repository bounds the work.

use std::sync::atomic::{AtomicUsize, Ordering};

/// The watches every repository of this process holds, together.
static HELD: AtomicUsize = AtomicUsize::new(0);

/// GitVolt's share of inotify's watches: half of the user's limit, for the editors, builds and
/// sync clients that watch too.
#[cfg(target_os = "linux")]
fn total() -> usize {
    static TOTAL: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *TOTAL.get_or_init(|| {
        std::fs::read_to_string("/proc/sys/fs/inotify/max_user_watches")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .map_or(super::MAX_FLAT_DIRS, |n| n / 2)
    })
}

/// A repository's part of the budget: the watches it holds. Given back when dropped.
#[derive(Debug, Default)]
pub(super) struct Lease {
    held: usize,
}

impl Lease {
    /// How many folders this repository may watch: what the others leave of the budget (Linux),
    /// or `MAX_FLAT_DIRS`.
    pub(super) fn available(&self) -> usize {
        #[cfg(target_os = "linux")]
        {
            total().saturating_sub(HELD.load(Ordering::Relaxed).saturating_sub(self.held))
        }
        #[cfg(not(target_os = "linux"))]
        {
            super::MAX_FLAT_DIRS
        }
    }

    /// This repository now holds `n` watches.
    pub(super) fn hold(&mut self, n: usize) {
        if n >= self.held {
            HELD.fetch_add(n - self.held, Ordering::Relaxed);
        } else {
            HELD.fetch_sub(self.held - n, Ordering::Relaxed);
        }
        self.held = n;
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        HELD.fetch_sub(self.held, Ordering::Relaxed);
    }
}
