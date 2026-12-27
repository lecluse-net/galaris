//! Share memory pressure across concurrent collectors. Never wait for a
//! different collector while holding part of a request or a database lock.
use std::{fs, sync::Mutex};

fn available() -> usize {
    let number = |path| fs::read_to_string(path).ok()?.trim().parse::<usize>().ok();
    let host = fs::read_to_string("/proc/meminfo").ok().and_then(|info| {
        info.lines().find(|line| line.starts_with("MemAvailable:"))?
            .split_whitespace().nth(1)?.parse::<usize>().ok()?.checked_mul(1024)
    });
    let container = number("/sys/fs/cgroup/memory.max").map(|limit| {
        let used = number("/sys/fs/cgroup/memory.current").unwrap_or(0);
        // The kernel can reclaim clean, inactive file cache under pressure.
        let inactive = fs::read_to_string("/sys/fs/cgroup/memory.stat").ok()
            .and_then(|info| info.lines().find_map(|line| {
                line.strip_prefix("inactive_file ")?.parse::<usize>().ok()
            })).unwrap_or(0);
        limit.saturating_sub(used.saturating_sub(inactive))
    });
    host.into_iter().chain(container).min()
        .unwrap_or_else(super::allocation_capacity).min(isize::MAX as usize)
}

#[derive(Default)]
struct Budget {
    held: usize,
    free: usize,
    refresh_at: usize,
}

impl Budget {
    fn claim(&mut self, bytes: usize, measure: impl FnOnce() -> usize) -> bool {
        let Some(next) = self.held.checked_add(bytes) else { return false };
        // Leave room to coalesce chunks or decode a second representation.
        // Sample again on growth and on pressure, not on every network frame.
        if next >= self.refresh_at || next > self.free.saturating_sub(bytes) {
            self.free = measure();
            self.refresh_at = next.saturating_mul(2).min(self.free);
        }
        if next > self.free {
            return false;
        }
        // Between samples, allow for the incoming buffer itself as well as
        // the additional copy still needed by the collector.
        self.free -= bytes;
        self.held = next;
        true
    }

    fn release(&mut self, bytes: usize) {
        self.held -= bytes;
        self.refresh_at = self.refresh_at.min(self.held.saturating_mul(2));
    }
}

static MEMORY: Mutex<Budget> = Mutex::new(Budget { held: 0, free: 0, refresh_at: 0 });

#[derive(Default)]
pub(crate) struct Reservation(usize);

impl Reservation {
    pub(crate) fn grow(&mut self, bytes: usize) -> bool {
        if bytes != 0 && !MEMORY.lock().unwrap_or_else(|e| e.into_inner()).claim(bytes, available) {
            return false;
        }
        self.0 += bytes;
        true
    }

    pub(crate) fn release(&mut self, bytes: usize) {
        if bytes != 0 {
            self.0 -= bytes;
            MEMORY.lock().unwrap_or_else(|e| e.into_inner()).release(bytes);
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.release(self.0);
    }
}

#[test]
fn collectors_share_available_memory_and_recover_after_release() {
    let mut budget = Budget::default();
    assert!(budget.claim(60, || 100));
    assert!(!budget.claim(50, || 100));
    assert!(budget.claim(10, || 100));
    assert!(!budget.claim(usize::MAX, || usize::MAX));
    budget.release(60);
    assert!(budget.claim(50, || 100));
    budget.release(60);
    assert!(!budget.claim(60, || 40));
    assert!(budget.claim(60, || 100));
}
