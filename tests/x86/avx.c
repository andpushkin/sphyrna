// AVX state where it can get lost: faults, signals, system calls, threads and other instructions.
// gcc -O2 -mavx2 -mfma -o avx avx.c
#include <cpuid.h>
#include <immintrin.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/time.h>
#include <ucontext.h>
#include <unistd.h>

static int bad;
static void check(const char *what, int ok) { printf("%s %s\n", ok ? "ok  " : "FAIL", what); bad += !ok; }

static char *page;
static volatile int came;
static uint64_t seen[2];
static int change;
static void on_fault(int s, siginfo_t *i, void *p) {
    ucontext_t *u = p;
    char *f = (char *)u->uc_mcontext.fpregs;
    uint32_t magic, size;
    memcpy(&magic, f + 464, 4);
    memcpy(&size, f + 480, 4);
    came = magic == 0x46505853 && size >= 832;
    memcpy(seen, f + 576 + 16 * 3, 16); // the upper half of YMM3
    if (change) { uint64_t v[2] = {77, 88}; memcpy(f + 576 + 16 * 3, v, 16); }
    // Destroy what the interrupted code has in its registers.
    __asm__ volatile("vpcmpeqd %%ymm3,%%ymm3,%%ymm3\n vmovdqa %%ymm3,%%ymm4\n vmovdqa %%ymm3,%%ymm5\n vmovdqa %%ymm3,%%ymm14" ::: "xmm3", "xmm4", "xmm5", "xmm14");
    mprotect(page, 4096, PROT_READ | PROT_WRITE);
}

// YMM3, YMM4 and YMM14 are written, then something faults, and then all are stored.
static void faulting(uint64_t *out, const uint64_t *in, void *at) {
    __asm__ volatile(
        "vmovdqu (%1),%%ymm3\n vpaddq %%ymm3,%%ymm3,%%ymm4\n vmovdqa %%xmm3,%%xmm14\n vpaddq %%ymm4,%%ymm3,%%ymm5\n"
        "vpaddq (%2),%%ymm5,%%ymm5\n"
        "vmovdqu %%ymm3,(%0)\n vmovdqu %%ymm4,32(%0)\n vmovdqu %%ymm5,64(%0)\n vmovdqu %%ymm14,96(%0)\n vzeroupper"
        :: "r"(out), "r"(in), "r"(at) : "xmm3", "xmm4", "xmm5", "xmm14", "memory");
}
static void loop_until(volatile int *flag, uint64_t *out, const uint64_t *in) {
    __asm__ volatile(
        "vmovdqu (%2),%%ymm3\n vpaddq %%ymm3,%%ymm3,%%ymm4\n vpxor %%xmm14,%%xmm14,%%xmm14\n"
        "1: vpaddq %%ymm4,%%ymm3,%%ymm5\n vpsubq %%ymm4,%%ymm5,%%ymm3\n vpor %%ymm3,%%ymm14,%%ymm14\n cmpl $0,(%0)\n je 1b\n"
        "vmovdqu %%ymm3,(%1)\n vmovdqu %%ymm4,32(%1)\n vmovdqu %%ymm5,64(%1)\n vmovdqu %%ymm14,96(%1)\n vzeroupper"
        :: "r"(flag), "r"(out), "r"(in) : "xmm3", "xmm4", "xmm5", "xmm14", "memory");
}
static volatile int ring;
static void on_alarm(int s) { __asm__ volatile("vpcmpeqd %%ymm3,%%ymm3,%%ymm3\n vmovdqa %%ymm3,%%ymm4\n vmovdqa %%ymm3,%%ymm14" ::: "xmm3", "xmm4", "xmm14"); ring++; }

static void *work(void *p) {
    uint64_t in[4] = {(uintptr_t)p, 2, 3, 4 + (uintptr_t)p}, out[4];
    for (int k = 0; k < 300; k++) {
        // One piece, so that nothing in between can change the register.
        long r = 24; // sched_yield
        __asm__ volatile("vmovdqu (%2),%%ymm9\n syscall\n vmovdqu %%ymm9,(%1)\n vzeroupper" : "+a"(r) : "r"(out), "r"(in) : "rcx", "r11", "xmm9", "memory");
        if (memcmp(in, out, sizeof in)) return p;
    }
    return 0;
}

int main(void) {
    unsigned a, b, c, d;
    __cpuid(1, a, b, c, d);
    check("cpuid has AVX and XSAVE", (c >> 26 & 7) == 7);
    unsigned lo, hi;
    __asm__ volatile("xgetbv" : "=a"(lo), "=d"(hi) : "c"(0));
    check("xgetbv has x87, SSE and AVX", (lo & 7) == 7);

    page = mmap(0, 4096, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    struct sigaction sa = {.sa_sigaction = on_fault, .sa_flags = SA_SIGINFO};
    sigaction(SIGSEGV, &sa, 0);
    uint64_t in[4] = {11, 22, 33, 44}, out[16];
    for (int round = 0; round < 3; round++) {
        change = round == 2;
        came = 0;
        mprotect(page, 4096, PROT_NONE);
        faulting(out, in, page);
        int ok = came && seen[0] == 33 && seen[1] == 44;
        for (int k = 0; k < 4; k++) {
            uint64_t v = change && k > 1 ? (k == 2 ? 77 : 88) : in[k];
            ok &= out[k] == v && out[4 + k] == 2 * in[k] && out[8 + k] == 3 * in[k] && out[12 + k] == (k < 2 ? in[k] : 0);
        }
        check(change ? "a handler can change an upper half" : "a fault keeps the upper halves", ok);
    }

    signal(SIGALRM, on_alarm);
    struct itimerval t = {{0, 300}, {0, 300}}, none = {0};
    setitimer(ITIMER_REAL, &t, 0);
    while (!ring) {}
    int ok = 1;
    for (int k = 0; k < 200; k++) {
        ring = 0;
        loop_until(&ring, out, in);
        for (int j = 0; j < 4; j++) ok &= out[j] == in[j] && out[4 + j] == 2 * in[j] && out[8 + j] == 3 * in[j] && out[12 + j] == in[j];
    }
    setitimer(ITIMER_REAL, &none, 0);
    check("signals in a loop keep the upper halves", ok);

    // xsave and xrstor, as the dynamic linker does it.
    static char area[1024] __attribute__((aligned(64)));
    __asm__ volatile(
        "vmovdqu (%1),%%ymm6\n mov $7,%%eax\n xor %%edx,%%edx\n xsave (%0)\n vpxor %%xmm6,%%xmm6,%%xmm6\n"
        "mov $7,%%eax\n xor %%edx,%%edx\n xrstor (%0)\n vmovdqu %%ymm6,(%2)\n vzeroupper"
        :: "r"(area), "r"(in), "r"(out) : "rax", "rdx", "xmm6", "memory");
    check("xsave and xrstor", !memcmp(out, in, 32) && !memcmp(area + 576 + 96, in + 2, 16));

    // The old encoding leaves the upper half alone, the new one clears it.
    __asm__ volatile(
        "vmovdqu (%0),%%ymm6\n vmovdqa %%ymm6,%%ymm7\n paddq %%xmm6,%%xmm6\n vpaddq %%xmm7,%%xmm7,%%xmm7\n"
        "vmovdqu %%ymm6,(%1)\n vmovdqu %%ymm7,32(%1)\n vzeroupper" :: "r"(in), "r"(out) : "xmm6", "xmm7", "memory");
    check("SSE keeps the upper half, AVX clears it", out[0] == 22 && out[2] == 33 && out[3] == 44 && out[4] == 22 && out[6] == 0 && out[7] == 0);

    // More registers than the translator holds at once.
    uint64_t many[64];
    for (int k = 0; k < 64; k++) many[k] = k * 1000 + 7;
    __asm__ volatile(
        ".irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15\n vmovdqu 32*\\n(%0),%%ymm\\n\n .endr\n"
        ".irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15\n vpaddq %%ymm\\n,%%ymm\\n,%%ymm\\n\n .endr\n"
        ".irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15\n vmovdqu %%ymm\\n,32*\\n(%0)\n .endr\n vzeroupper"
        :: "r"(many) : "memory", "xmm0", "xmm1", "xmm2", "xmm3", "xmm4", "xmm5", "xmm6", "xmm7", "xmm8", "xmm9", "xmm10", "xmm11", "xmm12", "xmm13", "xmm14", "xmm15");
    ok = 1;
    for (int k = 0; k < 64; k++) ok &= many[k] == 2 * (k * 1000 + 7);
    check("all sixteen registers", ok);

    pthread_t th[4];
    for (long k = 0; k < 4; k++) pthread_create(&th[k], 0, work, (void *)(k + 1));
    ok = 1;
    for (int k = 0; k < 4; k++) { void *r; pthread_join(th[k], &r); ok &= !r; }
    check("threads and system calls", ok);
    printf("%d failed\n", bad);
    return bad != 0;
}
