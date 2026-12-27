pub(crate) mod backup_validation;
pub(crate) mod buffers;
pub mod authorize;
pub mod database;
pub mod dbadmin;
pub(crate) mod editorial;
pub(crate) mod events;
pub mod health;
pub mod http;
pub(crate) mod outbound_https;
pub mod params;
pub(crate) mod release;
pub mod settings;
pub(crate) mod storage;
pub(crate) mod store;
pub(crate) mod team;
pub(crate) mod tls;
pub mod user;
pub(crate) mod websocket;

// Unicode decimal digits form ordered runs of ten, including adjacent math styles.
pub(crate) fn decimal_digit(ch: char) -> Option<u32> {
    use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};
    if let Some(value) = ch.to_digit(10) {
        return Some(value);
    }
    if ch.general_category() != GeneralCategory::DecimalNumber {
        return None;
    }
    let end = u32::from(ch);
    let mut start = end;
    while char::from_u32(start - 1)
        .is_some_and(|ch| ch.general_category() == GeneralCategory::DecimalNumber)
    {
        start -= 1;
    }
    Some((end - start) % 10)
}

/// A contiguous allocation cannot exceed Rust's addressable size or the
/// physical memory available to this host or container.
pub(crate) fn allocation_capacity() -> usize {
    let cgroup = std::fs::read_to_string("/sys/fs/cgroup/memory.max")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok());
    let machine = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|info| {
            let line = info.lines().find(|line| line.starts_with("MemTotal:"))?;
            line.split_whitespace()
                .nth(1)?
                .parse::<usize>()
                .ok()?
                .checked_mul(1024)
        });
    cgroup
        .into_iter()
        .chain(machine)
        .fold(isize::MAX as usize, usize::min)
}
