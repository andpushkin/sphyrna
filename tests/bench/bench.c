// Small CPU benchmarks. Each prints a checksum and its speed; the best of several runs in 0.4 s counts.
// compare.py runs them natively, with sphyrna, box64 and QEMU.
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
#define N 4096
static float fa[N], fb[N], fc[N]; static double da[64][64], db[64][64], dc[64][64]; static uint8_t ba[N * 4], bb[N * 4]; static uint32_t ia[N]; static uint64_t la[N];
static uint64_t integer(void) { uint64_t h = 1; for (int k = 0; k < 400000; k++) { h ^= h << 13; h ^= h >> 7; h ^= h << 17; h += k; } return h; }
static uint64_t bits(void) { uint64_t s = 0; for (int r = 0; r < 60; r++) for (int k = 0; k < N; k++) s += __builtin_popcountll(la[k]) + __builtin_ctzll(la[k] | 1ull << 60) + (la[k] >> (k & 63)); return s; }
static uint64_t saxpy(void) { for (int r = 0; r < 400; r++) for (int k = 0; k < N; k++) fc[k] = fa[k] * fb[k] + fc[k] * 0.5f; uint32_t u; memcpy(&u, &fc[77], 4); return u >> 6; }
static uint64_t matmul(void) { memset(dc, 0, sizeof dc); for (int i = 0; i < 64; i++) for (int k = 0; k < 64; k++) for (int j = 0; j < 64; j++) dc[i][j] += da[i][k] * db[k][j]; return (uint64_t)dc[5][9]; }
static uint64_t bytes(void) { uint64_t s = 0; for (int r = 0; r < 60; r++) { unsigned t = 0; for (int k = 0; k < N * 4; k++) { int d = ba[k] - bb[k]; t += d < 0 ? -d : d; } s += t; } return s; }
static uint64_t sortit(void) { static uint32_t v[N]; memcpy(v, ia, sizeof v); for (int g = N / 2; g; g /= 2) for (int i = g; i < N; i++) { uint32_t x = v[i]; int j = i; for (; j >= g && v[j - g] > x; j -= g) v[j] = v[j - g]; v[j] = x; } return v[N / 2]; }
static __attribute__((noinline)) int fib(int n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
static uint64_t calls(void) { return fib(24); }
static uint64_t scalar(void) { double x = 0.5, y = 0.1; for (int k = 0; k < 200000; k++) { double t = x * x - y * y + 0.3; y = 2 * x * y + 0.2; x = t; if (x * x + y * y > 4) { x *= 0.1; y *= 0.1; } } return (uint64_t)(fabs(x) * 1e3); }
static const struct { const char *n; uint64_t (*f)(void); } T[] = { {"integer", integer}, {"bits", bits}, {"sort", sortit}, {"calls", calls}, {"scalar-fp", scalar}, {"float-loop", saxpy}, {"matmul", matmul}, {"byte-sad", bytes} };
int main(void) {
    uint64_t z = 88172645463325252ull;
    for (int k = 0; k < N; k++) { z ^= z << 13; z ^= z >> 7; z ^= z << 17; la[k] = z; ia[k] = z; fa[k] = (z & 1023) / 512.0f; fb[k] = (z >> 20 & 1023) / 1024.0f; ba[k] = z; bb[k] = z >> 9; ba[k + N] = z >> 17; }
    for (int k = 0; k < 4096; k++) { da[k / 64][k % 64] = la[k] & 63; db[k / 64][k % 64] = la[k] >> 8 & 63; }
    for (int t = 0; t < sizeof T / sizeof *T; t++) {
        double best = 1e9, begin = now(); uint64_t c = 0; T[t].f(); memset(fc, 0, sizeof fc); c = T[t].f();
        while (now() - begin < 0.4) { double s = now(); T[t].f(); s = now() - s; if (s < best) best = s; }
        printf("%s %llx %.3f\n", T[t].n, (unsigned long long)c, 1 / best);
    }
}
