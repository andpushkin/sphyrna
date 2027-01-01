// What the firmware has in an arm64 guest. The words of it are `ARM.code` in mod.rs: as stubs_arm64.s -o stubs.o && objdump -d stubs.o
// x16 is the number of a service. The arguments go to the place that the first literal says, and a write to that of the second asks.
common: ldr x17, arguments
 str x16, [x17]
 stp x0, x1, [x17, #8]
 stp x2, x3, [x17, #24]
 mov x15, sp
 str x15, [x17, #40]
 stp x4, x5, [x17, #72]
 stp x6, x7, [x17, #88]
 ldr x15, door
 str w16, [x15]
 ldr x0, [x17, #48]
 ldr x15, [x17, #40]
 mov sp, x15
 ldr x15, [x17, #56]
 br x15
// Calls a program. Its instructions were written as data, and the processor may have older ones.
call: stp x29, x30, [sp, #-160]!
 stp x19, x20, [sp, #16]
 stp x21, x22, [sp, #32]
 stp x23, x24, [sp, #48]
 stp x25, x26, [sp, #64]
 stp x27, x28, [sp, #80]
 stp d8, d9, [sp, #96]
 stp d10, d11, [sp, #112]
 stp d12, d13, [sp, #128]
 stp d14, d15, [sp, #144]
 ldp x2, x3, [x17, #112]
1: dc cvau, x2
 add x2, x2, #32
 cmp x2, x3
 b.lo 1b
 dsb ish
 ic iallu
 dsb ish
 isb
 ldp x0, x1, [x17, #8]
 ldr x16, [x17, #64]
 blr x16
after: ldp x19, x20, [sp, #16]
 ldp x21, x22, [sp, #32]
 ldp x23, x24, [sp, #48]
 ldp x25, x26, [sp, #64]
 ldp x27, x28, [sp, #80]
 ldp d8, d9, [sp, #96]
 ldp d10, d11, [sp, #112]
 ldp d12, d13, [sp, #128]
 ldp d14, d15, [sp, #144]
 ldp x29, x30, [sp], #160
 mov w16, #151
 b common
back: ret
// The first instructions of the machine: page tables that leave all addresses as they are, caches, floating point and a stack.
start: mov x0, #0x00ff
 msr mair_el1, x0
 ldr x0, tables
 msr ttbr0_el1, x0
 ldr x0, translation
 msr tcr_el1, x0
 mov x0, #0x300000
 msr cpacr_el1, x0
 tlbi vmalle1
 dsb ish
 isb
 ldr x0, control
 msr sctlr_el1, x0
 isb
 ldr x0, stack
 mov sp, x0
 mov w16, #150
 b common
 .balign 8
arguments: .quad 0
door: .quad 0
tables: .quad 0
stack: .quad 0
// 36 bits of addresses, pages of 4 KiB, tables in the cache, nothing in the upper half.
translation: .quad 28 | 1 << 8 | 1 << 10 | 3 << 12 | 1 << 23 | 1 << 32
control: .quad 0x30d01985
