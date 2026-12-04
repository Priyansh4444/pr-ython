# Linux process launch experiment

Intel Core Ultra 7 255H on local Linux x86-64. The C parent used
`CLOCK_MONOTONIC_RAW` and pinned itself and its children to CPU 2.
The matched trial interleaved warmed launches in seeded random order and
redirected child stdout to /dev/null. The measured interval included spawn,
exec, execution, exit and waitpid. It did not include tool RPC or shell startup
except in the explicit shell trials. Frequency and system load changed between
runs. Compare each group within its own run.

| Matched, 160 launches each | Median |
|---|---:|
| Assembly ELF write and exit | 128.77 µs |
| Minimal Rust ELF parse, write and exit | 140.29 µs |
| ordinary Rust fastpython print | 560.35 µs |
| static Rust fastpython print | 426.52 µs |
| static Rust fastpython + fat LTO print | 417.70 µs |
| ordinary Rust fastpython empty | 568.91 µs |
| CPython print | 7.694 ms |
| CPython -S print | 6.069 ms |
| CPython JSON | 13.038 ms |
| Static Rust fallback JSON | 13.729 ms |
| Ordinary Rust fallback JSON | 13.794 ms |

The 7.7 KB `minimal.rs` ELF implements the core print grammar and uses two
Linux syscalls for successful nonempty output. It is an experimental bound
without fallback, environment checks, or a complete I/O error path. It passed
150 generated differential tests against CPython and rejected unsupported
multi-line input before output. Static LTO uses the regular Rust implementation
and preserved piped stdin, modules, arguments, interpreter exit status,
SIGTERM, and shim symlink handling per `check.py`. It uses static glibc and a
1.2 MB stripped binary. Startup mode dominates the LTO change.

The separate 80-launch shell test gave 1.116 ms direct Rust, 3.375 ms for
`bash -c 'exec ./fastpython-baseline ...'`, and 81.238 ms for the same command
through `bash -lc`. Empty login shell took 81.076 ms. These are costs of
the local configured login startup path, and measurements sampled a different
system load than the matched launch table.

A warm C AF_UNIX SOCK_SEQPACKET server gave 2.53 µs median for same-core
request-reply and 4.57 µs across CPUs 2 and 3. This measured just IPC with
a fixed response. An interpreter server would add parsing, execution and
state/reset overhead, while a separately started alias binary would still
pay launcher cost.

Saved measurements include `matched.csv`, `shell.csv` and
`spawn-methods.csv`. Rebuild and rerun the matched experiment on the
current checkout with a chosen CPU and sample count.

```sh
bash benchmarks/kernel/reproduce.sh 2 160 > /tmp/pr-ython-kernel.csv
python benchmarks/kernel/summarize.py /tmp/pr-ython-kernel.csv
```
