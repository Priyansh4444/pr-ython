// Lists the functions a program enters, in the order it first enters them.
//
//     cc -O2 -o layout tools/layout.c
//     nm PROGRAM | awk 'NF == 3 && tolower($2) ~ /[tiw]/' | sort -u -k1,1 > SYMBOLS
//     ./layout SYMBOLS OUT PROGRAM [ARG ...]
//
// Every function starts out with a breakpoint, which goes away when it is first hit. So the
// program runs at nearly its full speed, needs no special build, and shows the C library's
// startup too. It must have a fixed address. Tracing ends if it starts a thread or a process.
#define _GNU_SOURCE
#include <elf.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ptrace.h>
#include <sys/uio.h>
#include <sys/user.h>
#include <sys/wait.h>
#include <unistd.h>

#if defined(__x86_64__)
typedef unsigned char instruction;
static const instruction BREAK = 0xcc;
#define PC rip
#define PAST 1  // the address reported is past the breakpoint
#elif defined(__aarch64__)
typedef unsigned int instruction;
static const instruction BREAK = 0xd4200000;
#define PC pc
#define PAST 0
#else
#error "layout.c knows x86-64 and AArch64"
#endif

enum { SYMBOLS = 1 << 17 };
static unsigned long start[SYMBOLS];
static char *name[SYMBOLS];
static instruction original[SYMBOLS];
static size_t count;

static long find(unsigned long address) {
    size_t low = 0, high = count;
    while (low < high) {
        size_t middle = (low + high) / 2;
        if (start[middle] < address) low = middle + 1;
        else high = middle;
    }
    return low < count && start[low] == address ? (long)low : -1;
}

int main(int argc, char **argv) {
    if (argc < 4) {
        fprintf(stderr, "usage: %s SYMBOLS OUT PROGRAM [ARG ...]\n", argv[0]);
        return 2;
    }
    FILE *symbols = fopen(argv[1], "r"), *out = fopen(argv[2], "w");
    if (!symbols || !out) {
        perror("layout");
        return 1;
    }
    static char line[1 << 16];
    while (count < SYMBOLS && fgets(line, sizeof line, symbols)) {
        char *rest;
        start[count] = strtoul(line, &rest, 16);
        line[strcspn(line, "\n")] = 0;
        name[count++] = strdup(rest + 3);
    }
    pid_t child = fork();
    if (child == 0) {
        fclose(out);
        ptrace(PTRACE_TRACEME, 0, 0, 0);
        execv(argv[3], argv + 3);
        _exit(127);
    }
    int status;
    waitpid(child, &status, 0);
    if (!WIFSTOPPED(status)) return 1;
    ptrace(PTRACE_SETOPTIONS, child, 0,
           PTRACE_O_TRACEEXEC | PTRACE_O_TRACEFORK | PTRACE_O_TRACEVFORK | PTRACE_O_TRACECLONE | PTRACE_O_EXITKILL);
    char path[64];
    snprintf(path, sizeof path, "/proc/%d/mem", child);
    int memory = open(path, O_RDWR);
    for (size_t i = 0; i < count; i++) {
        if (pread(memory, &original[i], sizeof BREAK, start[i]) != sizeof BREAK
            || pwrite(memory, &BREAK, sizeof BREAK, start[i]) != sizeof BREAK) {
            fprintf(stderr, "layout: cannot set a breakpoint at %s\n", name[i]);
            kill(child, SIGKILL);
            return 1;
        }
    }
    int pending = 0;
    while (ptrace(PTRACE_CONT, child, 0, pending) == 0 && waitpid(child, &status, 0) == child && WIFSTOPPED(status)) {
        if (status >> 16) break;
        pending = WSTOPSIG(status);
        if (pending != SIGTRAP) continue;
        struct user_regs_struct registers;
        struct iovec area = {&registers, sizeof registers};
        if (ptrace(PTRACE_GETREGSET, child, NT_PRSTATUS, &area)) break;
        long hit = find(registers.PC - PAST);
        if (hit < 0) break;
        fprintf(out, "%s\n", name[hit]);
        if (pwrite(memory, &original[hit], sizeof BREAK, start[hit]) != sizeof BREAK) break;
        registers.PC -= PAST;
        if (ptrace(PTRACE_SETREGSET, child, NT_PRSTATUS, &area)) break;
        pending = 0;
    }
    if (!WIFEXITED(status) && !WIFSIGNALED(status)) kill(child, SIGKILL);
    return fclose(out) != 0;
}
