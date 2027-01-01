//! What Rust has no stable function for: compare and swap 16 bytes in one step.

/// Puts `new` there if `old` was there. Gives what was there.
///
/// # Safety
/// 16 bytes at `at` are memory that may be written, and the address is a multiple of 16.
pub unsafe fn swap_pair(at: *mut u8, old: [u64; 2], new: [u64; 2]) -> [u64; 2] {
    let (a, b): (u64, u64);
    #[cfg(target_arch = "aarch64")]
    std::arch::asm!(".arch_extension lse", "caspal x0, x1, x2, x3, [{at}]", at = in(reg) at,
        inout("x0") old[0] => a, inout("x1") old[1] => b, in("x2") new[0], in("x3") new[1]);
    // rbx belongs to the compiler. An address in it would be lost, so it gets a register of its own.
    #[cfg(target_arch = "x86_64")]
    std::arch::asm!("xchg {n}, rbx", "lock cmpxchg16b [rdi]", "mov rbx, {n}", n = inout(reg) new[0] => _,
        in("rdi") at, in("rcx") new[1], inout("rax") old[0] => a, inout("rdx") old[1] => b);
    [a, b]
}

#[test]
fn a_pair() {
    #[repr(align(16))]
    struct Two([u64; 2]);
    let mut v = Two([1, u64::MAX]);
    let at = (&raw mut v.0).cast::<u8>();
    for (old, new, was) in [([1, 0], [5, 6], [1, u64::MAX]), ([0, u64::MAX], [5, 6], [1, u64::MAX]), ([1, u64::MAX], [5, 6], [1, u64::MAX]), ([1, u64::MAX], [7, 7], [5, 6])] {
        // SAFETY: a variable with that alignment.
        assert_eq!(unsafe { swap_pair(at, old, new) }, was)
    }
}
