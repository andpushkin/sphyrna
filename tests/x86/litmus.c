// Litmus tests of x86 memory ordering. Outcomes that x86 forbids must never be seen.
// All accesses are plain machine loads and stores. Built for arm64 and run without sphyrna, the
// same source shows what the hardware does with no ordering added: a check of the test itself.
#define _GNU_SOURCE
#include <pthread.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#define N 4096
#ifdef __x86_64__
#define FENCE() __asm__ volatile("mfence" ::: "memory")
#define XCHG(p, v) ({ uint32_t old_ = (v); __asm__ volatile("xchgl %0, %1" : "+r"(old_), "+m"(*(p)) :: "memory"); old_; })
#else
#define FENCE() __asm__ volatile("" ::: "memory")
#define XCHG(p, v) ({ uint32_t old_ = *(p); *(p) = (v); old_; })
#endif
typedef volatile uint32_t V;
// Different cache lines, for three variables of each round.
struct slot { V x; char a[124]; V y; char b[124]; };
static struct slot *s;
static uint32_t r[4][N];
static pthread_barrier_t bar;
static int test, cpus, stop;

#define UNALIGNED(p) (*(volatile uint32_t *)((char *)&(p) + 6))
static void go(int who, int i) {
    struct slot *t = &s[(i * 577) % N];
    switch (test * 4 + who) {
    case 0: t->x = 1; t->y = 1; break;                                  // MP
    case 1: r[0][i] = t->y; r[1][i] = t->x; break;
    case 4: r[0][i] = t->x; t->y = 1; break;                            // LB
    case 5: r[1][i] = t->y; t->x = 1; break;
    case 8: t->x = 1; FENCE(); r[0][i] = t->y; break;                   // SB with mfence
    case 9: t->y = 1; FENCE(); r[1][i] = t->x; break;
    case 12: XCHG(&t->x, 1); r[0][i] = t->y; break;                     // SB with xchg
    case 13: XCHG(&t->y, 1); r[1][i] = t->x; break;
    case 16: t->x = 1; t->y = 2; break;                                 // 2+2W
    case 17: t->y = 1; t->x = 2; break;
    case 20: t->x = 2; t->y = 1; break;                                 // S
    case 21: r[0][i] = t->y; t->x = 1; break;
    case 24: t->x = 1; break;                                           // IRIW
    case 25: t->y = 1; break;
    case 26: r[0][i] = t->x; r[1][i] = t->y; break;
    case 27: r[2][i] = t->y; r[3][i] = t->x; break;
    case 28: UNALIGNED(t->x) = 1; UNALIGNED(t->y) = 1; break;           // MP, accesses not aligned
    case 29: r[0][i] = UNALIGNED(t->y); r[1][i] = UNALIGNED(t->x); break;
    case 32: *(volatile uint64_t *)&t->x = 1; *(volatile uint8_t *)&t->y = 1; break; // MP, mixed sizes
    case 33: r[0][i] = *(volatile uint8_t *)&t->y; r[1][i] = *(volatile uint16_t *)&t->x; break;
    case 36: *(volatile double *)&t->x = 1; *(volatile float *)&t->y = 1; break; // MP, SSE registers
    case 37: r[0][i] = *(volatile float *)&t->y; r[1][i] = *(volatile double *)&t->x; break;
    case 40: t->x = 1; r[0][i] = t->y; break;                           // SB: x86 allows this one
    case 41: t->y = 1; r[1][i] = t->x; break;
    }
}
static int bad(int i) {
    struct slot *t = &s[(i * 577) % N];
    switch (test) {
    case 1: return r[0][i] == 1 && r[1][i] == 1;
    case 2: case 3: case 10: return !r[0][i] && !r[1][i];
    case 4: return t->x == 1 && t->y == 1;
    case 5: return r[0][i] == 1 && t->x == 2;
    case 6: return r[0][i] && !r[1][i] && r[2][i] && !r[3][i];
    default: return r[0][i] && !r[1][i];
    }
}
static const char *names[] = { "MP", "LB", "SB+mfence", "SB+xchg", "2+2W", "S", "IRIW", "MP unaligned", "MP mixed sizes", "MP sse", "SB (allowed)" };
static int threads(void) { return test == 6 ? 4 : 2; }
static void *run(void *a) {
    int who = (int)(intptr_t)a;
    cpu_set_t c;
    for (int round = 0;; round++) {
        // Other cores each time.
        CPU_ZERO(&c); CPU_SET((who * (1 + round / 8 % 3) + round) % cpus, &c);
        sched_setaffinity(0, sizeof c, &c);
        pthread_barrier_wait(&bar);
        if (stop) return 0;
        for (int i = 0; i < N; i++) go(who, i);
        pthread_barrier_wait(&bar);
    }
}
int main(int n, char **v) {
    double seconds = n > 1 ? atof(v[1]) : 2;
    int fail = 0;
    cpus = sysconf(_SC_NPROCESSORS_ONLN);
    s = aligned_alloc(4096, sizeof *s * N);
    for (test = n > 2 ? atoi(v[2]) : 0; test < (n > 2 ? atoi(v[2]) + 1 : 11); test++) {
        pthread_t t[4];
        long seen = 0, rounds = 0;
        struct timespec a, b;
        stop = 0;
        pthread_barrier_init(&bar, 0, threads() + 1);
        for (intptr_t k = 0; k < threads(); k++) pthread_create(&t[k], 0, run, (void *)k);
        clock_gettime(CLOCK_MONOTONIC, &a);
        do {
            memset((void *)s, 0, sizeof *s * N);
            memset(r, 0, sizeof r);
            pthread_barrier_wait(&bar);
            pthread_barrier_wait(&bar);
            for (int i = 0; i < N; i++) seen += bad(i);
            rounds++;
            clock_gettime(CLOCK_MONOTONIC, &b);
        } while (b.tv_sec - a.tv_sec + (b.tv_nsec - a.tv_nsec) / 1e9 < seconds);
        stop = 1;
        pthread_barrier_wait(&bar);
        for (int k = 0; k < threads(); k++) pthread_join(t[k], 0);
        printf("%-15s %9ld of %ld%s\n", names[test], seen, rounds * N, test == 10 ? "" : seen ? "  FORBIDDEN" : "  ok");
        fflush(stdout);
        if (test != 10) fail |= seen != 0;
    }
    return fail;
}
