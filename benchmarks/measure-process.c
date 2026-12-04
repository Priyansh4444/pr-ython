// A small parent keeps pre-exec RSS out of the Python benchmark driver's heap.
#define _GNU_SOURCE
#include <fcntl.h>
#include <spawn.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>

extern char **environ;

static long long monotonic_ns(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return now.tv_sec * 1000000000LL + now.tv_nsec;
}

static long long cpu_ns(struct timeval elapsed) {
    return elapsed.tv_sec * 1000000000LL + elapsed.tv_usec * 1000LL;
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    posix_spawn_file_actions_t actions;
    if (posix_spawn_file_actions_init(&actions) ||
        posix_spawn_file_actions_addopen(&actions, 1, "/dev/null", O_WRONLY, 0))
        return 2;
    pid_t child;
    struct rusage usage;
    int status;
    long long start = monotonic_ns();
    if (posix_spawn(&child, argv[1], &actions, NULL, argv + 1, environ) ||
        wait4(child, &status, 0, &usage) < 0 || status != 0)
        return 1;
    long long elapsed = monotonic_ns() - start;
    posix_spawn_file_actions_destroy(&actions);
    printf("%lld %lld %ld\n", elapsed,
           cpu_ns(usage.ru_utime) + cpu_ns(usage.ru_stime), usage.ru_maxrss);
    return 0;
}
