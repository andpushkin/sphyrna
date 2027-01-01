// What only 32-bit programs can do: segments of their own, code of 16 bits, and signals with the old frame.
// Prints one line per check; the exit code is the number of failures.
#define _GNU_SOURCE
#include <pthread.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <ucontext.h>
#include <unistd.h>

static int failures;
#define CHECK(name, ok) do { int o_ = (ok); printf("%-34s %s\n", name, o_ ? "ok" : "FAILED"); fflush(stdout); failures += !o_; } while (0)

// What `modify_ldt` takes: <asm/ldt.h>, which not every system has.
struct descriptor { unsigned number, base, limit, wide : 1, contents : 2, read_only : 1, pages : 1, absent : 1, useable : 1; };

// Selectors of the descriptors that `modify_ldt` makes.
#define LOCAL(k) ((k) * 8 + 7)
static int segment(int k, void *base, unsigned limit, int wide, int code) {
    struct descriptor d = { .number = k, .base = (uintptr_t)base, .limit = limit, .wide = wide, .contents = code ? 2 : 0, .useable = 1 };
    return syscall(SYS_modify_ldt, 0x11, &d, sizeof d);
}

static sigjmp_buf env;
static volatile int seen_sig, seen_code, seen_trap, expected;
static void jump(int s, siginfo_t *i, void *u) {
    greg_t *g = ((ucontext_t *)u)->uc_mcontext.gregs;
    if (!expected) { printf("signal %d, trap %d, error %x at %x:%x\n", s, g[REG_TRAPNO], g[REG_ERR], g[REG_CS], g[REG_EIP]); fflush(stdout); _exit(99); }
    seen_sig = s; seen_code = i->si_code; seen_trap = ((ucontext_t *)u)->uc_mcontext.gregs[REG_TRAPNO];
    siglongjmp(env, 1);
}
// Is this the signal that it causes? All segment registers are in order again afterwards.
#define CAUSES(s, statement) ({ seen_sig = 0; expected = 1; if (!sigsetjmp(env, 1)) { statement; } \
    __asm__ volatile("push %%ss; pop %%ds; push %%ss; pop %%es" ::: "memory"); expected = 0; seen_sig == (s); })

// The old form of a handler finds the registers themselves after the number of the signal.
struct registers { unsigned gs, fs, es, ds, di, si, bp, sp, bx, dx, cx, ax, trap, err, ip, cs, flags, sp2, ss, fp, mask, cr2; };
static void old_form(int s, struct registers r) { seen_sig = s; seen_code = r.cs; *(volatile unsigned *)&r.ax = 0x1234567; }

static __thread int own = 5;
static void *thread(void *p) { own += (intptr_t)p; usleep(1000); return (void *)(intptr_t)own; }

// Call code in another segment. What it gives back is in EAX.
static unsigned far_call(int selector, unsigned at, unsigned count) {
    struct { uint32_t at; uint16_t selector; } __attribute__((packed)) to = { at, selector };
    unsigned r;
    __asm__ volatile("lcall *%2" : "=a"(r), "+c"(count) : "m"(to) : "edx", "cc", "memory");
    return r;
}

int main(void) {
    struct sigaction a = { .sa_sigaction = jump, .sa_flags = SA_SIGINFO };
    sigaction(SIGSEGV, &a, 0); sigaction(SIGBUS, &a, 0); sigaction(SIGILL, &a, 0);

    static uint32_t table[8] = { 10, 11, 12, 13, 14, 15, 16, 17 };
    CHECK("make a segment", segment(1, table, 15, 1, 0) == 0 && segment(3, table, 15, 1, 0) == 0);
    unsigned v;
    __asm__ volatile("mov %1, %%es; mov %%es:8, %0; movl $99, %%es:12; push %%ds; pop %%es" : "=&r"(v) : "r"(LOCAL(1)) : "memory");
    CHECK("data with a base", v == 12 && table[3] == 99);
    CHECK("not beyond the end", CAUSES(SIGSEGV, __asm__ volatile("mov %0, %%es; mov %%es:13, %%eax" :: "r"(LOCAL(1)) : "eax")) && seen_trap == 13);
    CHECK("no such segment", CAUSES(SIGSEGV, __asm__ volatile("mov %0, %%fs" :: "r"(LOCAL(9)))) && seen_trap == 13);
    char to[16] = "";
    unsigned si = 0, di = (uintptr_t)to, cx = 3;
    __asm__ volatile("push %%ds; mov %3, %%ds; cld; rep movsl; pop %%ds" : "+S"(si), "+D"(di), "+c"(cx) : "r"(LOCAL(1)) : "memory");
    CHECK("strings between segments", si == 12 && cx == 0 && !memcmp(to, table, 12) && !to[12]);
    struct { uint32_t at; uint16_t selector; } __attribute__((packed)) p = { 4, LOCAL(1) };
    __asm__ volatile("les %1, %0; mov %%es:(%0), %0; push %%ds; pop %%es" : "=&r"(v) : "m"(p) : "memory");
    CHECK("a far pointer", v == 11);
    segment(3, 0, 0, 0, 0);
    CHECK("a segment taken away", CAUSES(SIGSEGV, __asm__ volatile("mov %0, %%es; mov %%es:0, %%eax" :: "r"(LOCAL(3)) : "eax")));

    // 32-bit code and then 16-bit code in segments of their own.
    unsigned char *code = mmap(0, 4096, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memcpy(code, "\x8d\x41\x07\xcb", 4); // lea eax, [ecx+7]; retf
    memcpy(code + 256, "\x66\x31\xc0\x66\x31\xd2\x01\xc8\x66\x11\xd0\xe2\xf9\x66\xcb", 15); // xor eax, eax; xor edx, edx; 1: add ax, cx; adc eax, edx; loop 1b; retf
    memcpy(code + 512, "\x66\xb8\x14\x00\x00\x00\xcd\x80\x66\xcb", 10); // mov eax, 20; int 0x80; retf
    memcpy(code + 768, "\xa1\x04\x00\x8b\x1e\x08\x00\x01\xd8\x66\xcb", 11); // mov ax, [4]; mov bx, [8]; add ax, bx; retf
    CHECK("segments for code", segment(4, code, 0xfff, 1, 1) == 0 && segment(5, code + 256, 0xeff, 0, 1) == 0);
    CHECK("a far call", far_call(LOCAL(4), 0, 35) == 42);
    unsigned sum = 0;
    for (unsigned k = 1000; k; k--) { unsigned s = (sum & 0xffff) + k; sum = (sum & 0xffff0000) | (s & 0xffff); sum += s >> 16; }
    CHECK("16-bit code", far_call(LOCAL(5), 0, 1000) == sum);
    CHECK("a system call from there", far_call(LOCAL(5), 256, 0) == (unsigned)getpid());
    __asm__ volatile("push %%ds; mov %1, %%ds; lcall *%%ss:%2; pop %%ds" : "=a"(v) : "r"(LOCAL(1)), "m"(((struct { uint32_t at; uint16_t s; } __attribute__((packed))[]){ { 512, LOCAL(5) } })[0]) : "ebx", "ecx", "edx", "cc", "memory");
    CHECK("16-bit addresses", (v & 0xffff) == 11 + 12);
    CHECK("code only to its end", CAUSES(SIGSEGV, far_call(LOCAL(5), 0xf00, 0)));

    int bounds[2] = { -3, 4 };
    __asm__ volatile("bound %0, %1" :: "r"(4), "m"(bounds));
    CHECK("bound", CAUSES(SIGSEGV, __asm__ volatile("bound %0, %1" :: "r"(5), "m"(bounds))));
    CHECK("into", CAUSES(SIGSEGV, __asm__ volatile("mov $0x7f, %%al; inc %%al; into" ::: "eax", "cc")));
    CHECK("an interrupt that is not there", CAUSES(SIGSEGV, __asm__ volatile("int $0x21")) && seen_trap == 13);

    unsigned long long mm[3] = { 0x1122334455667788, 0x80ff7f0001808000, 0 };
    unsigned char part[8] = "........";
    di = (uintptr_t)part;
    __asm__ volatile("movq %1, %%mm1; movq %2, %%mm2; maskmovq %%mm2, %%mm1; paddw %%mm1, %%mm1; movq %%mm1, %3; emms"
        : "+D"(di), "+m"(mm[0]), "+m"(mm[1]), "=m"(mm[2]) :: "memory", "st", "st(1)", "st(2)", "st(3)", "st(4)", "st(5)", "st(6)", "st(7)");
    // The mask has the highest bits of bytes 1, 2, 6 and 7.
    CHECK("MMX", !memcmp(part, (char[]){ '.', 0x77, 0x66, '.', '.', '.', 0x22, 0x11 }, 8) && mm[2] == 0x22446688aaccef10);

    struct sigaction o = { .sa_handler = (void (*)(int))old_form };
    sigaction(SIGUSR1, &o, 0);
    unsigned ax = SYS_kill, eflags;
    __asm__ volatile("int $0x80; pushf; pop %1" : "+a"(ax), "=r"(eflags) : "b"(getpid()), "c"(SIGUSR1) : "memory");
    CHECK("the old frame", seen_sig == SIGUSR1 && seen_code == 0x23 && ax == 0x1234567);
    double d = 1.5;
    __asm__ volatile("fldl %0; int $0x80; fstpl %0" : "+m"(d), "=a"(ax) : "a"(SYS_kill), "b"(getpid()), "c"(SIGUSR1) : "memory", "st");
    CHECK("floating point after it", d == 1.5);

    pthread_t t[8];
    int good = 1;
    for (int k = 0; k < 8; k++) pthread_create(&t[k], 0, thread, (void *)(intptr_t)k);
    for (int k = 0; k < 8; k++) { void *r; pthread_join(t[k], &r); good &= (intptr_t)r == 5 + k; }
    CHECK("a segment for each thread", good && own == 5);
    return failures;
}
