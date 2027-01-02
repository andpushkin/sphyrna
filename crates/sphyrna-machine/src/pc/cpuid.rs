//! What the processors of a machine say about themselves, where those of this computer run them.

/// One answer of `cpuid`: function, index, whether the index counts, then eax, ebx, ecx, edx.
pub type Leaf = [u32; 10];

/// What processor `n` of `all` says about itself, from what the host's can do. Every processor is a core of one package.
pub fn describe(leaves: &mut Vec<Leaf>, n: u32, all: u32) {
    let bits = all.next_power_of_two().trailing_zeros();
    leaves.retain(|l| !matches!(l[0], 0xb | 0x1f));
    for l in leaves.iter_mut() {
        match l[0] {
            // Its number, and how many there are. The timer of the APIC may be set to a time, and this is a machine that is not real.
            1 => {
                l[4] = l[4] & 0xffff | (all.min(255)) << 16 | n << 24;
                l[5] |= 1 << 24 | 1 << 31;
                l[6] = l[6] & !(1 << 28) | ((all > 1) as u32) << 28;
            }
            // Caches of Intel's: shared by all from the third level on.
            4 if l[3] & 31 != 0 => l[3] = l[3] & 0x3fff | (if l[3] >> 5 & 7 >= 3 { (1 << bits) - 1 } else { 0 }) << 14 | ((1u32 << bits) - 1).min(63) << 26,
            // AMD's way to say the same.
            0x8000_0008 => l[5] = l[5] & !0xf0ff | bits << 12 | (all - 1).min(255),
            0x8000_001d if l[3] & 31 != 0 => l[3] = l[3] & 0x3fff | (if l[3] >> 5 & 7 >= 3 { all - 1 } else { 0 }) << 14,
            0x8000_001e => (l[3], l[4], l[5]) = (n, n, 0),
            // The processor's name, which hypervisors leave out.
            0x8000_0002..=0x8000_0004 => {
                #[allow(unused_unsafe)]
                // SAFETY: every 64-bit processor has these.
                let r = unsafe { std::arch::x86_64::__cpuid(l[0]) };
                (l[3], l[4], l[5], l[6]) = (r.eax, r.ebx, r.ecx, r.edx)
            }
            _ => {}
        }
    }
    // Levels: one thread in a core, and all cores.
    for (k, v) in [[0, 1, 1 << 8], [bits, all, 2 << 8 | 1], [0, 0, 2]].into_iter().enumerate() { leaves.push([0xb, k as u32, 1, v[0], v[1], v[2], n, 0, 0, 0]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Leaves as a processor with two threads in each of 11 cores may give them.
    fn told(n: u32, all: u32) -> Vec<Leaf> {
        let mut l: Vec<Leaf> = vec![
            [1, 0, 0, 0xa06a4, 0x7780_0800, 1 << 28, 0xbfeb_fbff, 0, 0, 0],
            [4, 0, 1, 0xfc00_4121, 0x02c0_003f, 63, 0, 0, 0, 0],
            [4, 3, 1, 0xfc1f_c163, 0x02c0_003f, 0x5fff, 4, 0, 0, 0],
            [4, 4, 1, 0, 0, 0, 0, 0, 0, 0],
            [0xb, 0, 1, 1, 2, 0x100, 0x77, 0, 0, 0],
            [0x1f, 0, 1, 1, 2, 0x100, 0x77, 0, 0, 0],
            [0x8000_0008, 0, 0, 0x302e, 0, 0xffff, 0, 0, 0, 0],
        ];
        describe(&mut l, n, all);
        l
    }
    fn leaf(l: &[Leaf], f: u32, index: u32) -> [u32; 4] { l.iter().find(|l| (l[0], l[1]) == (f, index)).unwrap()[3..7].try_into().unwrap() }

    /// All ways to ask for the number of a processor give the same, and nothing of the host's own is left.
    #[test]
    fn processors_know_who_they_are() {
        for all in [1, 2, 3, 8, 22, 64] {
            for n in 0..all {
                let l = told(n, all);
                let one = leaf(&l, 1, 0);
                assert_eq!((one[0], one[1] >> 24, one[1] >> 16 & 255, one[1] & 0xffff), (0xa06a4, n, all, 0x800));
                assert_eq!((one[2] >> 31, one[2] >> 24 & 1, one[3] >> 28 & 1), (1, 1, (all > 1) as u32));
                let (threads, cores) = (leaf(&l, 0xb, 0), leaf(&l, 0xb, 1));
                assert_eq!((threads[0], threads[1], threads[3], cores[1], cores[3]), (0, 1, n, all, n));
                // As many bits as the numbers need.
                assert!(1 << cores[0] >= all && (all == 1 || 1 << (cores[0] - 1) < all));
                assert_eq!((leaf(&l, 0xb, 2)[2] >> 8, l.iter().any(|l| l[0] == 0x1f)), (0, false));
                assert_eq!(leaf(&l, 0x8000_0008, 0)[2] & 255, all - 1);
                // A core has its first cache for itself, and all share the last.
                assert_eq!((leaf(&l, 4, 0)[0] >> 14 & 0xfff, leaf(&l, 4, 3)[0] >> 14 & 0xfff), (0, all.next_power_of_two() - 1));
                assert_eq!((leaf(&l, 4, 0)[0] & 0x3fff, leaf(&l, 4, 4)[0]), (0x121, 0));
            }
        }
    }
}
