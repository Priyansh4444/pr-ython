#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <spawn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
extern char **environ;

struct trial { char *name; char *cmd[5]; };
static uint64_t now(void) {
  struct timespec ts;
  clock_gettime(CLOCK_MONOTONIC_RAW, &ts);
  return (uint64_t)ts.tv_sec * 1000000000ULL + ts.tv_nsec;
}

int main(int argc, char **argv) {
  if (argc != 4) return 64;
  struct trial tests[] = {
    {"asm_empty", {"./asm_empty"}},
    {"asm_write", {"./asm_write"}},
    {"static_c_empty", {"./static_c_empty"}},
    {"static_c_write", {"./static_c_write"}},
    {"dynamic_c_empty", {"./dynamic_c_empty"}},
    {"dynamic_c_write", {"./dynamic_c_write"}},
    {"fastpython_empty", {argv[1], "-c", ""}},
    {"fastpython_print", {argv[1], "-c", "print('ok')"}},
    {"fastpython_fallback", {argv[1], "-c", "import json; print(json.dumps([1,2]))"}},
    {"rust_no_std", {"./rust-no-std", "-c", "print('ok')"}},
    {"rust_static_print", {"./fastpython-static", "-c", "print('ok')"}},
    {"rust_lto_print", {"./fastpython-lto", "-c", "print('ok')"}},
    {"rust_static_lto_print", {"./fastpython-static-lto", "-c", "print('ok')"}},
    {"cpython_empty", {argv[2], "-c", ""}},
    {"cpython_print", {argv[2], "-c", "print('ok')"}},
    {"static_lto_fallback", {"./fastpython-static-lto", "-c", "import json; print(json.dumps([1,2]))"}},
    {"cpython_json", {argv[2], "-c", "import json; print(json.dumps([1,2]))"}},
    {"cpython_nosite", {argv[2], "-S", "-c", "print('ok')"}},
    {"bash_empty", {"/usr/bin/bash", "-c", ":"}},
    {"bash_print", {"/usr/bin/bash", "-c", "printf 'ok\\n'"}},
  };
  int ntests = sizeof tests / sizeof *tests;
  int iterations = atoi(argv[3]);
  posix_spawn_file_actions_t actions;
  posix_spawn_file_actions_init(&actions);
  posix_spawn_file_actions_addopen(&actions, 1, "/dev/null", O_WRONLY, 0);
  srand(42);
  printf("iteration,variant,wall_ns\n");
  for (int i = -10; i < iterations; ++i) {
    int order[32];
    for (int j = 0; j < ntests; ++j) order[j] = j;
    for (int j = ntests - 1; j > 0; --j) {
      int swap = rand() % (j + 1);
      int old = order[j];
      order[j] = order[swap];
      order[swap] = old;
    }
    for (int j = 0; j < ntests; ++j) {
      struct trial *t = &tests[order[j]];
      pid_t child;
      int status;
      uint64_t start = now();
      int err = posix_spawn(&child, t->cmd[0], &actions, NULL, t->cmd, environ);
      if (err || waitpid(child, &status, 0) < 0 || status != 0) {
        fprintf(stderr, "%s: spawn=%d, wait=%d errno=%d\n", t->name, err, status, errno);
        return 1;
      }
      uint64_t elapsed = now() - start;
      if (i >= 0) printf("%d,%s,%lu\n", i, t->name, elapsed);
    }
  }
  posix_spawn_file_actions_destroy(&actions);
}
