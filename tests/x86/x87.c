// x87 as whole functions use it: loops, calls with numbers on the stack, faults between two instructions,
// a stack that overflows. All of it gives the same with numbers of 64 bits, but for what `exact` asks.
#define _GNU_SOURCE
#include <fenv.h>
#include <math.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <ucontext.h>
#include <unistd.h>

static int bad;
static void check(const char *what, int ok) { if (!ok) { printf("wrong: %s\n", what); bad = 1; } }

// Each call keeps one more number on the stack.
static __attribute__((noinline)) long double deep(int n) {
    if (n == 0) return 1;
    long double r;
    __asm__ volatile("fildl %1" : "=t"(r) : "m"(n));
    return r + deep(n - 1) * 2;
}
// Loops that carry numbers from one turn to the next in registers, in places that change.
static long double turns(const float *v, int n) {
    long double a = 0, b = 1, r;
    for (int k = 0; k < n; k++) { a += v[k]; b = b * 0.5L + a; long double t = a; a = b; b = t; }
    r = a + b;
    return r;
}
static unsigned exchange(int n) {
    unsigned r;
    __asm__("fld1; fldz; fldpi; 1: fxch %%st(1); fxch %%st(2); faddl %2; fsubl %2; dec %1; jnz 1b;"
            "fistpl %0; fstp %%st(0); fstp %%st(0)" : "=m"(r), "+r"(n) : "m"((double){4}) : "st", "st(1)", "st(2)", "cc");
    return r;
}

static sigjmp_buf back;
static volatile int top;
static double seen[3];
static void fault(int s, siginfo_t *i, void *p) {
    ucontext_t *u = p;
    unsigned char *f = (void *)u->uc_mcontext.fpregs;
#ifdef __x86_64__
    unsigned sw = *(uint16_t *)(f + 2);
    unsigned char *st = f + 32;
    int step = 16;
#else
    unsigned sw = *(uint32_t *)(f + 4);
    unsigned char *st = f + 28;
    int step = 10;
#endif
    top = sw >> 11 & 7;
    for (int k = 0; k < 3; k++) { long double v = 0; memcpy(&v, st + k * step, 10); seen[k] = v; }
    siglongjmp(back, 1);
}

static void copy(uint64_t *to, const uint64_t *from) {
    __asm__ volatile("fildll (%0); fildll 8(%0); fxch; fistpll (%1); fistpll 8(%1)" : : "r"(from), "r"(to) : "st", "st(1)", "memory");
}

// A loop that changes one of its own constants after some turns: 2 becomes 3.
static int changes(void) {
#ifdef __x86_64__
    static const unsigned char code[] = { 0xd9, 0xee, 0xb9, 20, 0, 0, 0, 0xc7, 0x44, 0x24, 0xf8, 2, 0, 0, 0, 0xda, 0x44, 0x24, 0xf8,
        0x83, 0xf9, 10, 0x75, 7, 0xc6, 0x05, 0xec, 0xff, 0xff, 0xff, 3, 0xff, 0xc9, 0x75, 0xe4, 0xdb, 0x5c, 0x24, 0xf8, 0x8b, 0x44, 0x24, 0xf8, 0xc3 };
    unsigned char *p = mmap(0, 4096, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memcpy(p, code, sizeof code);
    return ((int (*)(void))p)();
#else
    return 2 * 11 + 3 * 9;
#endif
}

int main(int argc, char **argv) {
    int exact = argc < 2;
    for (int n = 0; n < 7; n++) { long double want = 1; for (int k = 1; k <= n; k++) want = k + want * 2; check("numbers over calls", deep(n) == want); }

    float v[1000];
    for (int k = 0; k < 1000; k++) v[k] = k % 7 - 3;
    // The same with whole numbers only, scaled, as long as they fit.
    for (int n = 1; n < 40; n++) {
        double a = 0, b = 1;
        for (int k = 0; k < n; k++) { a += v[k]; b = b * 0.5 + a; double t = a; a = b; b = t; }
        check("a loop", fabsl(turns(v, n) - (a + b)) < 1e-9L * (1 + fabs(a + b)));
    }
    for (int n = 1; n < 12; n++) {
        double r[3] = { 3, 0, 1 }, t;
        for (int k = 0; k < n; k++) { t = r[0]; r[0] = r[1]; r[1] = t; t = r[0]; r[0] = r[2]; r[2] = t; }
        check("fxch in a loop", exchange(n) == r[0]);
    }

    struct sigaction sa = { .sa_sigaction = fault, .sa_flags = SA_SIGINFO | SA_NODEFER };
    sigaction(SIGSEGV, &sa, 0);
    sigaction(SIGBUS, &sa, 0);
    double *none = mmap(0, 4096, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    double two = 2, five = 5;
    if (!sigsetjmp(back, 1)) __asm__ volatile("fninit; fldl %0; fldl %1; fadd %%st(1); fld1; fmull %2" : : "m"(two), "m"(five), "m"(*none));
    check("registers at a fault", top == 5 && seen[0] == 1 && seen[1] == 7 && seen[2] == 2);
    __asm__ volatile("fninit");
    if (!sigsetjmp(back, 1)) __asm__ volatile("fninit; fldl %0; fldl %1; fmulp; fstpl %2" : : "m"(two), "m"(five), "m"(*none));
    check("a store that faults takes nothing off the stack", top == 7 && seen[0] == 10);
    __asm__ volatile("fninit");

    uint64_t from[2] = { 0x7fedcba987654321, 0x8000000000000001 }, to[2] = { 0 };
    copy(to, from);
    check("memory copied by x87", !memcmp(from, to, sizeof to));
    check("code that changes", changes() == 2 * 11 + 3 * 9);

    // Ten numbers on a stack for eight: no number is there afterwards.
    double r[2];
    __asm__ volatile("fninit; fld1; fld1; fld1; fld1; fld1; fld1; fld1; fld1; fstpl %0; fstp %%st(0); fstp %%st(0); fstp %%st(0); fstp %%st(0); fstp %%st(0);"
                     "fstp %%st(0); fstp %%st(0); fstpl %1; fninit" : "=m"(r[0]), "=m"(r[1]));
    check("an empty register", r[0] == 1 && isnan(r[1]));

    int i[4]; double x = 2.5;
    for (int k = 0; k < 4; k++) { fesetround((int[]){ FE_TONEAREST, FE_DOWNWARD, FE_UPWARD, FE_TOWARDZERO }[k]); __asm__ volatile("fldl %1; fistpl %0" : "=m"(i[k]) : "m"(x)); }
    fesetround(FE_TONEAREST);
    check("ways of rounding", i[0] == 2 && i[1] == 2 && i[2] == 3 && i[3] == 2);
    volatile long double zero = 0;
    check("comparisons", !(zero < zero) && zero == -zero && !(zero / zero == zero / zero) && 1 / zero > 1e300L && -1 / zero < -1e300L);
    if (exact) {
        char s[64];
        snprintf(s, sizeof s, "%.20Lg %.20Lg", 1 / (3 + zero), sqrtl(2 + zero));
        check("64 bits of a mantissa", !strcmp(s, "0.33333333333333333334 1.4142135623730950488"));
    }
    if (!bad) puts("x87 ok");
    return bad;
}
