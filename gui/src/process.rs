//! What Linux says about a process.
use std::fs;

/// How much a process has used.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Used { /// In hundredths of a second, on all processors.
    pub time: u64, /// In bytes.
    pub memory: u64 }
pub fn used(process: u32) -> Option<Used> {
    let of = |f: &str| fs::read_to_string(format!("/proc/{process}/{f}")).ok();
    Some(Used { time: time(&of("stat")?)?, memory: of("status")?.lines().find_map(|l| l.strip_prefix("VmRSS:")?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok())? << 10 })
}
fn time(stat: &str) -> Option<u64> {
    // The name is in parentheses and can have anything in it.
    let mut w = stat.rsplit_once(')')?.1.split_whitespace().skip(11);
    Some(w.next()?.parse::<u64>().ok()? + w.next()?.parse::<u64>().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn use_of_a_process() {
        assert_eq!(time("7 (a) b) S 1 7 7 0 -1 4194560 1 2 3 4 50 6 0 0 20 0"), Some(56));
        assert!(used(std::process::id()).unwrap().memory > 1 << 20);
    }
}
