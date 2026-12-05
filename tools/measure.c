/* Runs one command and reports its wall time and peak RSS as JSON on stderr.
 *
 * tools/corpus.py builds this and runs it inside the sandbox, so that the numbers cover only the
 * interpreter under test. It is a small static program on purpose: Linux carries a process's
 * peak RSS across exec, so a child forked from a large parent (a Python wrapper, say) would
 * report at least the parent's size. A child forked from this program starts near zero, and its
 * peak survives an exec, so a pr-ython run that hands off to CPython is measured as a whole.
 * The command's stdout and stderr go to /dev/null; stdin is passed through.
 */
#include <fcntl.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    struct timespec start, end;
    clock_gettime(CLOCK_MONOTONIC, &start);
    pid_t pid = fork();
    if (pid < 0) return 2;
    if (pid == 0) {
        int null = open("/dev/null", O_WRONLY);
        dup2(null, 1);
        dup2(null, 2);
        execv(argv[1], argv + 1);
        _exit(127);
    }
    int status;
    struct rusage usage;
    if (wait4(pid, &status, 0, &usage) < 0) return 2;
    clock_gettime(CLOCK_MONOTONIC, &end);
    long long ns = (end.tv_sec - start.tv_sec) * 1000000000LL + (end.tv_nsec - start.tv_nsec);
    int code = WIFEXITED(status) ? WEXITSTATUS(status) : -WTERMSIG(status);
    fprintf(stderr, "{\"ns\": %lld, \"rss_kb\": %ld, \"status\": %d}\n", ns, usage.ru_maxrss, code);
    return 0;
}
