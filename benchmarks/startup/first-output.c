// Time one fresh process from posix_spawn to the first stdout byte and wait4.
// The parent controls argv and verifies the command's complete output separately.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

extern char **environ;

static long long now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC_RAW, &t)) {
        perror("clock_gettime");
        exit(2);
    }
    return t.tv_sec * 1000000000LL + t.tv_nsec;
}

int main(int argc, char **argv) {
    int output[2];
    posix_spawn_file_actions_t actions;
    if (argc < 2 || pipe2(output, O_CLOEXEC) ||
        posix_spawn_file_actions_init(&actions) ||
        posix_spawn_file_actions_adddup2(&actions, output[1], STDOUT_FILENO))
        return 2;
    pid_t child;
    long long start = now();
    int err = posix_spawn(&child, argv[1], &actions, NULL, argv + 1, environ);
    if (err) {
        errno = err;
        perror("posix_spawn");
        return 2;
    }
    close(output[1]);
    char buf[4096];
    long long first = 0;
    ssize_t count;
    for (;;) {
        count = read(output[0], buf, sizeof buf);
        if (count < 0 && errno == EINTR) continue;
        if (count <= 0) break;
        if (!first) first = now() - start;
    }
    struct rusage usage;
    int status;
    pid_t waited;
    do {
        waited = wait4(child, &status, 0, &usage);
    } while (waited < 0 && errno == EINTR);
    long long wall = now() - start;
    close(output[0]);
    posix_spawn_file_actions_destroy(&actions);
    if (count < 0 || waited != child || status != 0) return 1;
    printf("%lld %lld %ld\n", first, wall, usage.ru_minflt);
}
