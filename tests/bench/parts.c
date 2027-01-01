// Times single kinds of work, to see where an engine loses time. The same program runs as an ordinary one, and as the first and
// only one of a machine (see parts.py). Each line: a name, and nanoseconds for one piece of work, the best of a few runs.
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/reboot.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define KEEP(x) __asm__ volatile("" : "+r"(x))
#ifdef __x86_64__
#define V "+x"
#else
#define V "+w"
#endif
#define APART __attribute__((noinline, noclone, aligned(64)))
typedef uint64_t u64;
typedef uint32_t v4 __attribute__((vector_size(16)));
typedef double d2 __attribute__((vector_size(16)));

static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1e9 + t.tv_nsec; }

// Whole numbers, with nothing in memory.
static void numbers(long n) { u64 a = 1, b = 3; while (n--) { a ^= a << 13; a ^= a >> 7; a ^= a << 17; b = b * 5 + a; KEEP(b); } }
// A comparison and a branch on its result, which is easy to foresee.
static void branches(long n) { u64 a = 0; for (long k = 0; k < n; k++) { if (a > 100) a -= 100; KEEP(a); if ((a & 7) == 3) a += 2; KEEP(a); a++; } }
static uint32_t small[1024];
static void memory(long n) { u64 s = 0; for (long k = 0; k < n; k++) { s += small[k & 1023]; KEEP(s); small[(k + 7) & 1023] = s; } }
// One number on each of 1024 pages.
static char *wide;
static void pages(long n) { u64 s = 0; for (long k = 0; k < n; k++) { s += *(volatile char *)(wide + (k * 4160 & (4096 * 1024 - 1))); KEEP(s); } }
static APART long leaf(long a) { KEEP(a); return a + 1; }
static void calls(long n) { long a = 0; while (n--) a = leaf(a); }
#define F(k) static APART long f##k(long a) { KEEP(a); return a * 3 + k; }
F(0) F(1) F(2) F(3) F(4) F(5) F(6) F(7)
static long (*volatile table[])(long) = { f0, f1, f2, f3, f4, f5, f6, f7 };
static void pointers(long n) { long a = 0; while (n--) a = table[n & 7](a); }
static void doubles(long n) { double a = 1, b = 1.0000001; __asm__ volatile("" : V(b)); while (n--) { a = a * b + 0.5; a = a / b - 0.5; __asm__ volatile("" : V(a)); } }
static void vectors(long n) { v4 a = { 1, 2, 3, 4 }, b = { 5, 6, 7, 8 }; while (n--) { a = (a << 7 | a >> 25) + b; b ^= a * 3; __asm__ volatile("" : V(a), V(b)); } }
static void floats(long n) { d2 a = { 1, 2 }, b = { 1.0000001, 0.999999 }; while (n--) { a = a * b + b; __asm__ volatile("" : V(a)); } }
static void atomics(long n) { static long x; while (n--) __atomic_fetch_add(&x, 1, __ATOMIC_SEQ_CST); }
static void copies(long n) { static char a[65536], b[65536]; char *to = a, *from = b; while (n--) { KEEP(to); KEEP(from); memcpy(to, from, 65536); __asm__ volatile("" ::: "memory"); } }
static void system_calls(long n) { while (n--) syscall(SYS_getppid); }
// Two processes wake each other, one piece of work is there and back.
static void switches(long n) {
    int a[2], b[2]; char c = 0;
    if (pipe(a) || pipe(b)) exit(1);
    pid_t p = fork();
    if (!p) { while (read(a[0], &c, 1) == 1 && c == 0) if (write(b[1], &c, 1) != 1) break; _exit(0); }
    while (n--) if (write(a[1], &c, 1) != 1 || read(b[0], &c, 1) != 1) exit(1);
    c = 1; if (write(a[1], &c, 1) != 1) exit(1);
    waitpid(p, 0, 0);
    close(a[0]); close(a[1]); close(b[0]); close(b[1]);
}
static void processes(long n) { while (n--) { pid_t p = fork(); if (!p) _exit(0); waitpid(p, 0, 0); } }
// The kernel gives a page at its first use.
static void faults(long n) {
    char *p = mmap(0, n * 4096, 3, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    for (long k = 0; k < n; k++) *(volatile char *)(p + k * 4096) = 1;
    munmap(p, n * 4096);
}
// Functions that were never there before, which add 1 fifteen times and return. Each runs once.
static void new_code(long n) {
    unsigned char one[64];
#ifdef __x86_64__
    for (int k = 0; k < 15; k++) memcpy(one + 4 * k, "\x48\x83\xc7\x01", 4); // add rdi, 1
    memcpy(one + 60, "\x48\x97\xc3\x90", 4); // xchg rax, rdi; ret
#else
    for (int k = 0; k < 16; k++) memcpy(one + 4 * k, &(uint32_t){ k < 15 ? 0x91000400 : 0xd65f03c0 }, 4); // add x0, x0, #1; ret
#endif
    char *p = mmap(0, n * 64, 7, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    for (long k = 0; k < n; k++) memcpy(p + 64 * k, one, 64);
    __builtin___clear_cache(p, p + n * 64);
    long a = 0;
    for (long k = 0; k < n; k++) a = ((long (*)(long))(p + 64 * k))(a);
    if (a != 15 * n) exit(1);
    munmap(p, n * 64);
}

static const struct { const char *name; void (*f)(long); long n; } parts[] = {
    { "numbers", numbers, 4000000 }, { "branches", branches, 4000000 }, { "memory", memory, 4000000 }, { "pages", pages, 1000000 },
    { "calls", calls, 4000000 }, { "pointers", pointers, 2000000 }, { "doubles", doubles, 2000000 }, { "floats", floats, 1000000 }, { "vectors", vectors, 2000000 },
    { "atomics", atomics, 2000000 }, { "copies", copies, 2000 }, { "system_calls", system_calls, 100000 }, { "switches", switches, 5000 },
    { "processes", processes, 200 }, { "faults", faults, 5000 }, { "new_code", new_code, 20000 },
};
int main(int argc, char **argv) {
    wide = mmap(0, 4096 * 1024, 3, MAP_PRIVATE | MAP_ANONYMOUS | MAP_POPULATE, -1, 0);
    madvise(wide, 4096 * 1024, MADV_NOHUGEPAGE);
    // One part only, for a number of runs. (Linux may give its first program other words.)
    int only = 0, runs = argc > 2 ? atoi(argv[2]) : 4;
    for (unsigned k = 0; argc > 1 && k < sizeof parts / sizeof *parts; k++) only |= !strcmp(argv[1], parts[k].name);
    for (unsigned k = 0; k < sizeof parts / sizeof *parts; k++) {
        if (only && strcmp(argv[1], parts[k].name)) continue;
        double best = 1e30;
        for (int r = 0; r < (only ? runs : 4); r++) { double t = now(); parts[k].f(parts[k].n); t = (now() - t) / parts[k].n; if (t < best) best = t; }
        printf("PART %s %.2f\n", parts[k].name, best); fflush(stdout);
    }
    if (getpid() == 1) { sync(); reboot(RB_POWER_OFF); }
}
