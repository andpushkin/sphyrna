// What several processors do to each other: count in the same place, write code that others run, and take pages away that others use.
// Ends with 0 if all is as the processor's manual says. `processors [SECONDS]`, for each test.
// For x86-64 (gcc -mcx16) and arm64 (gcc -march=armv8.1-a).
#define _GNU_SOURCE
#include <pthread.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#define THREADS 4
static pthread_barrier_t bar;
static volatile int stop;
static double seconds = 1;
static int wrong;
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static void all(void *(*f)(void *)) {
    pthread_t t[THREADS];
    pthread_barrier_init(&bar, NULL, THREADS);
    stop = 0;
    for (long k = 0; k < THREADS; k++) pthread_create(&t[k], NULL, f, (void *)k);
    for (int k = 0; k < THREADS; k++) pthread_join(t[k], NULL);
}
static void say(const char *what, int good, unsigned long n) { printf("%s  %s (%lu)\n", good ? "ok    " : "FAILED", what, n); fflush(stdout); wrong |= !good; }

// Each way to count has its own place. The second time these are in a page with code that runs, where no write is a simple one.
#define ROUNDS 100000
#define PLACES 12
static uint8_t *page;
#ifdef __x86_64__
#define PAUSE() __asm__ volatile("pause")
static const uint8_t back_again[] = { 0xc3 };
static void count_once(volatile uint64_t *c, long me) {
    __asm__ volatile("lock incq %0" : "+m"(c[0]));
    __asm__ volatile("lock addl $3, %0" : "+m"(*(volatile uint32_t *)&c[1]));
    __asm__ volatile("lock subw $1, %0" : "+m"(*(volatile uint16_t *)&c[2]));
    __asm__ volatile("lock incb %0" : "+m"(*(volatile uint8_t *)&c[3]));
    uint64_t one = 1, old = c[5], new;
    __asm__ volatile("lock xaddq %0, %1" : "+r"(one), "+m"(c[4]));
    do new = old + 1; while (!__atomic_compare_exchange_n(&c[5], &old, new, 1, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST));
    // A lock by xchg around a plain count.
    uint32_t got;
    do { got = 1; __asm__ volatile("xchgl %0, %1" : "+r"(got), "+m"(*(volatile uint32_t *)&c[6])); if (got) __asm__ volatile("pause"); } while (got);
    c[7]++;
    *(volatile uint32_t *)&c[6] = 0;
    // 16 bytes at once: both halves count.
    uint64_t lo = c[8], hi = c[9]; uint8_t done;
    do __asm__ volatile("lock cmpxchg16b %1" : "=@ccz"(done), "+m"(*(volatile __int128 *)&c[8]), "+a"(lo), "+d"(hi) : "b"(lo + 1), "c"(hi + 2)); while (!done);
    // Each thread turns its own bit around.
    __asm__ volatile("lock btcq %1, %0" : "+m"(c[10]) : "r"((uint64_t)me));
    __asm__ volatile("lock xorq %1, %0" : "+m"(c[11]) : "r"((uint64_t)256 << me));
}
#else
#define PAUSE() __asm__ volatile("yield")
static const uint8_t back_again[] = { 0xc0, 0x03, 0x5f, 0xd6 };
// By load and store exclusive: until nobody was in between.
#define EXCLUSIVE(load, store, r, p, by) ({ uint64_t v_; uint32_t no_; do __asm__ volatile(load " %" r "0, %2\n add %0, %0, %3\n " store " %w1, %" r "0, %2" : "=&r"(v_), "=&r"(no_), "+Q"(*(p)) : "I"(by)); while (no_); })
static void count_once(volatile uint64_t *c, long me) {
    __asm__ volatile("ldadd %1, xzr, %0" : "+Q"(c[0]) : "r"(1l));
    EXCLUSIVE("ldxr", "stxr", "w", (volatile uint32_t *)&c[1], 3);
    __asm__ volatile("ldaddalh %w1, wzr, %0" : "+Q"(*(volatile uint16_t *)&c[2]) : "r"(-1));
    EXCLUSIVE("ldxrb", "stxrb", "w", (volatile uint8_t *)&c[3], 1);
    EXCLUSIVE("ldaxr", "stlxr", "", &c[4], 1);
    uint64_t old = c[5], was;
    do { was = old; __asm__ volatile("casal %0, %2, %1" : "+r"(old), "+Q"(c[5]) : "r"(was + 1)); } while (old != was);
    // A lock around a plain count.
    uint32_t got;
    do { __asm__ volatile("swpa %w2, %w0, %1" : "=r"(got), "+Q"(*(volatile uint32_t *)&c[6]) : "r"(1)); if (got) PAUSE(); } while (got);
    c[7]++;
    __asm__ volatile("stlr wzr, %0" : "=Q"(*(volatile uint32_t *)&c[6])::"memory");
    // 16 bytes at once, in both ways at the same time: both halves count.
    if (me & 1) {
        register uint64_t lo __asm__("x0") = c[8], hi __asm__("x1") = c[9], l, h;
        register uint64_t new_lo __asm__("x2"), new_hi __asm__("x3");
        do {
            l = lo; h = hi; new_lo = l + 1; new_hi = h + 2;
            __asm__ volatile("caspal x0, x1, x2, x3, %2" : "+r"(lo), "+r"(hi), "+Q"(*(volatile __int128 *)&c[8]) : "r"(new_lo), "r"(new_hi));
        } while (lo != l || hi != h);
    } else {
        uint64_t lo, hi; uint32_t no;
        do __asm__ volatile("ldxp %0, %1, %3\n add %0, %0, 1\n add %1, %1, 2\n stxp %w2, %0, %1, %3" : "=&r"(lo), "=&r"(hi), "=&r"(no), "+Q"(*(volatile __int128 *)&c[8])); while (no);
    }
    // Each thread turns its own bit around.
    __asm__ volatile("ldeoral %1, xzr, %0" : "+Q"(c[10]) : "r"(1l << me));
    __asm__ volatile("ldeor %1, xzr, %0" : "+Q"(c[11]) : "r"(256l << me));
}
#endif
static void *count(void *me) {
    pthread_barrier_wait(&bar);
    for (long n = 0; n < ROUNDS; n++) {
        count_once((void *)(page + 1024), (long)me);
        // The page's code, so that it is translated again and again.
        if (page[0] && n % 64 == 0) ((void (*)(void))page)();
    }
    return NULL;
}
static void counting(const char *what, int code) {
    memset(page, 0, 4096);
    if (code) memcpy(page, back_again, sizeof back_again);
    __builtin___clear_cache((char *)page, (char *)page + 64);
    all(count);
    uint64_t *c = (void *)(page + 1024), n = (uint64_t)THREADS * ROUNDS;
    int good = c[0] == n && (uint32_t)c[1] == (uint32_t)(3 * n) && (uint16_t)c[2] == (uint16_t)-n && (uint8_t)c[3] == (uint8_t)n && c[4] == n && c[5] == n && c[7] == n
        && c[8] == n && c[9] == 2 * n && c[10] == 0 && c[11] == 0;
    say(what, good, n);
    if (!good) for (int k = 0; k < PLACES; k++) printf("  %d: %lu\n", k, c[k]);
}

// The first thread changes a function and then says so. Whoever knows that must not see an older one.
static volatile uint32_t told;
#ifdef __x86_64__
static const uint8_t code[] = { 0xb8, 0, 0, 0, 0, 0xc3 };
static void put(uint32_t n) { *(volatile uint32_t *)(page + 1) = n; }
static void look(void) { uint32_t a = 0, c = 0, b, d; __asm__ volatile("cpuid" : "+a"(a), "=b"(b), "+c"(c), "=d"(d)::"memory"); }
#else
// movz w0, N; movk w0, N, lsl 16; ret. The guest says that it has changed one.
static const uint32_t code[] = { 0x52800000, 0x72a00000, 0xd65f03c0 };
static void put(uint32_t n) {
    // The upper half changes first, and the number may be too high for a moment. Not too low.
    for (int k = 1; k >= 0; k--) { ((volatile uint32_t *)page)[k] = code[k] | (n >> 16 * k & 0xffff) << 5; __builtin___clear_cache((char *)page, (char *)page + 8); }
}
static void look(void) { __asm__ volatile("dmb ishld\n isb" ::: "memory"); }
#endif
static volatile int older;
static void *change(void *me) {
    pthread_barrier_wait(&bar);
    uint32_t n = 0;
    double until = now() + seconds;
    if (!me) {
        while (now() < until) {
            for (int k = 0; k < 20; k++) { put(++n); __atomic_store_n(&told, n, __ATOMIC_RELEASE); }
            usleep(n % 300 == 0);
        }
        stop = 1;
        return (void *)0;
    }
    while (!stop) {
        uint32_t want = told, got;
        look();
        got = ((uint32_t(*)(void))page)();
        if ((int32_t)(got - want) < 0) older++;
    }
    return NULL;
}

// The first thread makes a page read-only, and then nobody may change it any more. The others write all the time.
static uint8_t *many;
#define PAGES 8
static __thread sigjmp_buf back;
static void fault(int s) { siglongjmp(back, 1); }
static volatile unsigned long late, times;
static void *take(void *me) {
    pthread_barrier_wait(&bar);
    double until = now() + seconds;
    if (!me) {
        while (now() < until) for (int p = 0; p < PAGES; p++) {
            volatile uint64_t *c = (void *)(many + 4096 * p);
            mprotect((void *)c, 4096, PROT_READ);
            uint64_t before[THREADS];
            for (int k = 1; k < THREADS; k++) before[k] = c[k];
            for (int k = 0; k < 200; k++) PAUSE();
            for (int k = 1; k < THREADS; k++) if (c[k] != before[k]) late++;
            if (times++ & 1) { munmap((void *)c, 4096); mmap((void *)c, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0); }
            else mprotect((void *)c, 4096, PROT_READ | PROT_WRITE);
        }
        stop = 1;
        return NULL;
    }
    while (!stop) for (int p = 0; p < PAGES; p++) if (!sigsetjmp(back, 1)) for (int k = 0; k < 50; k++) ((volatile uint64_t *)(many + 4096 * p))[(long)me]++;
    return NULL;
}

int main(int n, char **a) {
    if (n > 1) seconds = atof(a[1]);
    page = mmap(NULL, 4096, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    counting("counting in the same place", 0);
    counting("counting in a page with code", 1);
    memcpy(page, code, sizeof code);
    __builtin___clear_cache((char *)page, (char *)page + 64);
    all(change);
    say("code that another thread changes", older == 0, told);
    if (older) printf("  %d times older than what was told\n", older);
    struct sigaction s = { .sa_handler = fault };
    sigaction(SIGSEGV, &s, NULL);
    sigaction(SIGBUS, &s, NULL);
    many = mmap(NULL, 4096 * PAGES, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    all(take);
    say("pages that another thread takes away", late == 0, times);
    return wrong;
}
