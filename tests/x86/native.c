// Functions of libc and libm that sphyrna replaces: results, errno, and speed.
#define _GNU_SOURCE
#include <errno.h>
#include <math.h>
#include <signal.h>
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
static int failures;
#define CHECK(name, ok) do { int o_ = (ok); if (!o_) printf("%-34s FAILED\n", name); failures += !o_; } while (0)
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static sigjmp_buf env;
static void jump(int s) { siglongjmp(env, 1); }
int main(void) {
    char a[256], b[256];
    for (int n = 0; n < 200; n++) {
        for (int k = 0; k < 256; k++) a[k] = b[k] = k * 7 + 1;
        memmove(a + 5, a, n); for (int k = 0; k < n; k++) CHECK("memmove", a[5 + k] == b[k]);
        memset(a, n, n); for (int k = 0; k < n; k++) CHECK("memset", a[k] == (char)n);
        memset(a, 'x', n); a[n] = 0; CHECK("strlen", strlen(a) == n);
        a[n / 2] = n > 1 ? 'y' : a[n / 2]; if (n > 1) CHECK("strchr", strchr(a, 'y') == a + n / 2);
        strcpy(b, a); CHECK("strcmp", !strcmp(a, b)); b[n / 2]++; CHECK("strcmp <", strcmp(a, b) < 0); CHECK("memcmp >", memcmp(b, a, n + 1) > 0);
    }
    volatile double x = 1000, m = -1, z = 0;
    errno = 0; CHECK("exp overflow", isinf(exp(x)) && errno == ERANGE);
    errno = 0; CHECK("log of -1", isnan(log(m)) && errno == EDOM);
    errno = 0; CHECK("pow(0, -1)", isinf(pow(z, m)) && errno == ERANGE);
    errno = 0; CHECK("sin", sin(z) == 0 && fabs(sin(x) - 0.82687954053200256) < 1e-15 && errno == 0);
    CHECK("float", fabsf(powf(2.0f, 0.5f) - 1.41421354f) < 1e-7f);
    char *page = mmap(0, 8192, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    mprotect(page + 4096, 4096, PROT_NONE);
    signal(SIGSEGV, jump);
    volatile int caught = 0;
    if (!sigsetjmp(env, 1)) memset(page, 1, 5000); else caught = 1;
    CHECK("fault in memset", caught);
    caught = 0;
    if (!sigsetjmp(env, 1)) memcpy(page, page + 2048, 3000); else caught = 1;
    CHECK("fault in memcpy", caught);
    double t = now(), sum = 0;
    for (int k = 0; k < 2000000; k++) sum += sin(k * 0.001) * exp(-k * 1e-6) + pow(k + 1, 0.3);
    printf("libm    %.3f s  (%.10g)\n", now() - t, sum);
    t = now(); size_t l = 0; for (int k = 0; k < 5000000; k++) { a[k & 63] = 'q'; l += strlen(a); }
    printf("strlen  %.3f s  (%zu)\n", now() - t, l);
    char *big = malloc(1 << 20); memset(big, 1, 1 << 20);
    t = now(); for (int k = 0; k < 4000; k++) memcpy(big, big + (1 << 19), 1 << 19);
    printf("memcpy  %.3f s\n", now() - t);
    printf("%d failures\n", failures);
    return failures != 0;
}
