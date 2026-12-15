// Lists the functions a program enters, in the order it first enters them.
//
//     cc -O2 -o layout tools/layout.c
//     nm PROGRAM | awk 'NF == 3 && tolower($2) ~ /[tiw]/' | sort -u -k1,1 > SYMBOLS
//     ./layout SYMBOLS OUT PROGRAM [ARG ...]
//
// The program runs one instruction at a time, so this needs no special build and no
// permission, and sees the C library's startup too. It stops when the program starts another.
#define _GNU_SOURCE
#include <elf.h>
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
#define PC rip
#else
#define PC pc
#endif

enum { SYMBOLS = 1 << 17, STEPS = 1500000 };
static unsigned long start[SYMBOLS];
static char *name[SYMBOLS];
static char seen[SYMBOLS];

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
    size_t count = 0;
    while (count < SYMBOLS && fgets(line, sizeof line, symbols)) {
        char *rest;
        start[count] = strtoul(line, &rest, 16);
        line[strcspn(line, "\n")] = 0;
        name[count++] = strdup(rest + 3);
    }
    if (count < 2) return 1;
    pid_t child = fork();
    if (child == 0) {
        fclose(out);
        ptrace(PTRACE_TRACEME, 0, 0, 0);
        execv(argv[3], argv + 3);
        _exit(127);
    }
    int status;
    waitpid(child, &status, 0);
    ptrace(PTRACE_SETOPTIONS, child, 0, PTRACE_O_TRACEEXEC | PTRACE_O_EXITKILL);
    size_t current = 0;
    for (long step = 0; step < STEPS && WIFSTOPPED(status) && status >> 16 != PTRACE_EVENT_EXEC; step++) {
        struct user_regs_struct registers;
        struct iovec area = {&registers, sizeof registers};
        if (ptrace(PTRACE_GETREGSET, child, NT_PRSTATUS, &area)) break;
        unsigned long at = registers.PC;
        if (at >= start[0] && at < start[count - 1] && !(at >= start[current] && at < start[current + 1])) {
            size_t low = 0, high = count - 1;
            while (high - low > 1) {
                size_t middle = (low + high) / 2;
                if (start[middle] <= at) low = middle;
                else high = middle;
            }
            current = low;
            if (!seen[current]) fprintf(out, "%s\n", name[current]);
            seen[current] = 1;
        }
        int signal = WSTOPSIG(status);
        if (ptrace(PTRACE_SINGLESTEP, child, 0, signal == SIGTRAP ? 0 : signal)) break;
        if (waitpid(child, &status, 0) < 0) break;
    }
    if (WIFSTOPPED(status)) kill(child, SIGKILL);
    return fclose(out) != 0;
}
