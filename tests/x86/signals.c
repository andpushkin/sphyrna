// Signals, faults and code that changes itself. Prints one line per check; the exit code is the number of failures.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <ucontext.h>
#include <unistd.h>

static int failures;
#define CHECK(name, ok) do { int o_ = (ok); printf("%-34s %s\n", name, o_ ? "ok" : "FAILED"); fflush(stdout); failures += !o_; } while (0)

static sigjmp_buf env;
static volatile uint64_t seen_addr, seen_rip, seen_reg;
static volatile int seen_sig, count;
static char *page;

static void set(int s, void (*h)(int, siginfo_t *, void *), int flags) {
    struct sigaction a = { .sa_sigaction = h, .sa_flags = SA_SIGINFO | flags };
    sigaction(s, &a, 0);
}
static void jump(int s, siginfo_t *i, void *u) { seen_sig = s; seen_addr = (uint64_t)i->si_addr; siglongjmp(env, 1); }
static void open_page(int s, siginfo_t *i, void *u) {
    count++;
    seen_reg = ((ucontext_t *)u)->uc_mcontext.gregs[REG_RBX];
    mprotect(page, 4096, PROT_READ | PROT_WRITE);
}
static void skip3(int s, siginfo_t *i, void *u) {
    greg_t *g = ((ucontext_t *)u)->uc_mcontext.gregs;
    seen_rip = g[REG_RIP]; g[REG_RIP] += 3; g[REG_RAX] = 77;
}
static void tick(int s, siginfo_t *i, void *u) { count++; }
static volatile uintptr_t handler_sp;
static void where(int s, siginfo_t *i, void *u) { int x; handler_sp = (uintptr_t)&x; count++; }
static int deeper(int n) { volatile char b[4096]; b[n & 4095] = 1; return n ? deeper(n + 1) + b[1] : 0; }

static volatile int quit;
static pthread_barrier_t bar;
// Registers of all kinds must survive signals at any place.
static void *busy(void *a) {
    uint64_t errors = 0;
    pthread_barrier_wait(&bar);
    for (uint32_t k = 1; !quit; k++) {
        uint64_t x = k, y = k * 3ull; double d = k, e = 1.5;
        for (int i = 0; i < 50; i++) { x = x * 6364136223846793005ull + 1; y ^= x >> 7; d = d * 1.0000001 + e; }
        uint64_t x2 = k, y2 = k * 3ull; volatile double d2 = k;
        for (int i = 0; i < 50; i++) { x2 = x2 * 6364136223846793005ull + 1; y2 ^= x2 >> 7; d2 = d2 * 1.0000001 + e; }
        errors += x != x2 || y != y2 || d != d2;
    }
    return (void *)errors;
}

typedef int (*fn)(void);
static void put(unsigned char *p, int v) { p[0] = 0xb8; memcpy(p + 1, &v, 4); p[5] = 0xc3; }

int main(void) {
    page = mmap(0, 4096, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);

    set(SIGSEGV, jump, 0);
    if (!sigsetjmp(env, 1)) *(volatile int *)0x1234 = 1;
    CHECK("null pointer write", seen_sig == SIGSEGV && seen_addr == 0x1234);
    seen_addr = 0;
    if (!sigsetjmp(env, 1)) (void)*(volatile char *)(page + 5);
    CHECK("read of PROT_NONE", seen_addr == (uint64_t)page + 5);
    if (!sigsetjmp(env, 1)) ((fn)0x4321)();
    CHECK("call to nowhere", seen_addr == 0x4321);

    set(SIGSEGV, open_page, 0);
    uint64_t rbx = 0x1122334455667788;
    __asm__ volatile("movl $5, (%0)" : : "r"(page + 8), "b"(rbx) : "memory");
    CHECK("fault repaired by the handler", count == 1 && seen_reg == rbx && *(int *)(page + 8) == 5);

    set(SIGSEGV, skip3, 0);
    uint64_t got, at;
    __asm__ volatile("leaq 1f(%%rip), %1\n xorl %%eax, %%eax\n1: movq (%%rax), %%rax" : "=&a"(got), "=&r"(at));
    CHECK("handler changes registers", got == 77 && seen_rip == at);

    set(SIGFPE, jump, 0); seen_sig = 0;
    volatile int zero = 0;
    if (!sigsetjmp(env, 1)) zero = 5 / zero;
    CHECK("division by zero", seen_sig == SIGFPE);
    set(SIGILL, jump, 0); seen_sig = 0;
    if (!sigsetjmp(env, 1)) __asm__ volatile("ud2");
    CHECK("ud2", seen_sig == SIGILL);

    stack_t st = { .ss_sp = malloc(65536), .ss_size = 65536 }, old;
    sigaltstack(&st, 0);
    count = 0; set(SIGUSR1, where, SA_ONSTACK); raise(SIGUSR1);
    CHECK("alternate stack", count == 1 && handler_sp - (uintptr_t)st.ss_sp < 65536);
    set(SIGSEGV, jump, SA_ONSTACK); seen_sig = 0;
    if (!sigsetjmp(env, 1)) deeper(1);
    CHECK("stack overflow", seen_sig == SIGSEGV);
    sigaltstack(0, &old);
    CHECK("off the alternate stack again", old.ss_flags == 0 && old.ss_sp == st.ss_sp);

    sigset_t m, was; sigemptyset(&m); sigaddset(&m, SIGUSR1); count = 0;
    set(SIGUSR1, tick, 0);
    sigprocmask(SIG_BLOCK, &m, &was); raise(SIGUSR1); int before = count;
    sigprocmask(SIG_SETMASK, &was, 0);
    CHECK("blocked, then delivered", before == 0 && count == 1);

    int p[2]; char c = 0; pipe(p); count = 0;
    set(SIGALRM, tick, SA_RESTART);
    if (!fork()) { usleep(150000); write(p[1], "x", 1); _exit(3); }
    struct itimerval t = { .it_value.tv_usec = 50000 };
    setitimer(ITIMER_REAL, &t, 0);
    int r = read(p[0], &c, 1);
    CHECK("read restarted", r == 1 && c == 'x' && count == 1);
    set(SIGALRM, tick, 0);
    setitimer(ITIMER_REAL, &t, 0);
    r = read(p[0], &c, 1);
    CHECK("read interrupted", r == -1 && errno == EINTR && count == 2);
    int status; wait(&status);
    CHECK("exit code of a child", WIFEXITED(status) && WEXITSTATUS(status) == 3);
    if (!fork()) { signal(SIGSEGV, SIG_DFL); *(volatile int *)8 = 1; _exit(0); }
    wait(&status);
    CHECK("child killed by SIGSEGV", WIFSIGNALED(status) && WTERMSIG(status) == SIGSEGV);

    pthread_t th[3]; uint64_t bad = 0; count = 0;
    set(SIGUSR2, tick, SA_RESTART);
    pthread_barrier_init(&bar, 0, 4);
    for (int k = 0; k < 3; k++) pthread_create(&th[k], 0, busy, 0);
    pthread_barrier_wait(&bar);
    for (int k = 0; k < 30000; k++) { pthread_kill(th[k % 3], SIGUSR2); if (k % 16 == 0) usleep(50); }
    quit = 1;
    for (int k = 0; k < 3; k++) { void *e; pthread_join(th[k], &e); bad += (uint64_t)e; }
    printf("  %d signals taken\n", count);
    CHECK("registers survive signals", bad == 0 && count > 1000);

    unsigned char *code = mmap(0, 8192, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    int ok = 1;
    for (int k = 0; k < 2000; k++) { put(code + k % 7 * 16, k); ok &= ((fn)(code + k % 7 * 16))() == k; }
    CHECK("code written over", ok);
    ok = 1;
    for (int k = 0; k < 200; k++) { put(code + 4093, k); ok &= ((fn)(code + 4093))() == k; }
    CHECK("code across two pages", ok);
    int fd = open("/dev/zero", O_RDONLY);
    put(code, 9); ok = ((fn)code)() == 9;
    unsigned char buf[6]; put(buf, 10); int q[2]; pipe(q); write(q[1], buf, 6);
    ok &= read(q[0], code, 6) == 6 && ((fn)code)() == 10;
    CHECK("code read from a file", ok);
    mprotect(code, 4096, PROT_READ | PROT_EXEC); set(SIGSEGV, jump, 0); seen_addr = 0;
    ((fn)code)();
    if (!sigsetjmp(env, 1)) code[1] = 1;
    CHECK("write to protected code faults", seen_addr == (uint64_t)code + 1 && ((fn)code)() == 10);
    (void)fd;
    return failures;
}
