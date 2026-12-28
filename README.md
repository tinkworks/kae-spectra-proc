# kae-spectra-proc

The process table for macOS and Linux: pid, parent, process group, user, start time, CPU time, RSS and trees, from libproc and /proc.

A library, `kae_spectra_proc`, with one dependency (`libc`). It is not on crates.io: depend on a git revision.

```toml
kae-spectra-proc = { git = "https://github.com/tinkworks/kae-spectra-proc", rev = "<sha>" }
```

```rust
let table = kae_spectra_proc::snapshot()?;               // every process, in pid order
let me = kae_spectra_proc::process(std::process::id())?; // one, or None
let tree = kae_spectra_proc::descendants(&table, 4242);  // children, theirs, ..., nearest first
let kids = kae_spectra_proc::children(&table, 4242);
let line = kae_spectra_proc::ancestors(&table, 4242);    // its parent, the parent's parent, ...
let job = kae_spectra_proc::group(&table, 4242);         // a process group
```

A `Process` has `pid`, `ppid`, `pgid`, `uid` (real), `start_time`, `cpu_time` (user plus system),
`reaped_cpu_time` (that of its ended children, below), `rss_bytes`, `reading` (below) and `command` (the short name). `(pid, start_time)` names one process
until the host reboots: pids are reused, the pair isn't.

The CPU use of each process is its `cpu_time` in two snapshots over the wall time between them:

```rust
let (t0, before) = (Instant::now(), kae_spectra_proc::snapshot()?);
// ... later ...
let (t1, after) = (Instant::now(), kae_spectra_proc::snapshot()?);
for (process, rate) in kae_spectra_proc::cpu_rates(&before, &after, t1 - t0) {
    // Some(0.5): half of one CPU; more than 1.0: several threads.
}
```

`cpu_rates` matches processes by `(pid, start_time)`. The rate is `None`, not 0, for a process that isn't in
the first snapshot or whose `cpu_time` is `None` in either, when its `cpu_time` went down, and when no time passed.

A process that starts and ends between two snapshots is in neither. What it used is in its parent's
`reaped_cpu_time`: the CPU time of the children that ended and that it waited for, and of theirs. All of a child's time is
added at once when its parent waits, so to add it to the rates above, take off what the first snapshot already
showed of the children that are gone. An orphan's time goes to the process that adopts it (pid 1 or a subreaper),
once that one waits for it. A child that no process waits for is in no one's.

| | macOS | Linux |
|---|---|---|
| The list | `sysctl kern.proc.all` (`struct kinfo_proc`, what `ps` reads) | the numeric directories of `/proc` |
| Per process | `proc_pidinfo(PROC_PIDTASKALLINFO)`; `process(pid)` falls back to `sysctl kern.proc.pid` | `/proc/<pid>/stat` and `status` |
| `start_time` from | the Unix epoch | the boot |
| `cpu_time` | Mach ticks × `mach_timebase_info` (125/3 ns on Apple Silicon) | clock ticks ÷ `sysconf(_SC_CLK_TCK)` |
| `reaped_cpu_time` | `proc_pid_rusage`'s `ri_child_user_time` + `ri_child_system_time`, Mach ticks | `cutime` + `cstime` of `stat`, clock ticks |
| `command` | `pbi_name` (32 bytes), else `p_comm` (16) | `comm` (15) |

On macOS `reaped_cpu_time` has two surprises, seen on 27.3.1. It starts again at 0 when the process calls `exec`, as a shell
does for the last command of a wrapper script, and what it had is lost: subtract with `saturating_sub`. And a
child of a process that ignores `SIGCHLD` is in it twice; on Linux it isn't in it at all.

Where `cpu_time`, `reaped_cpu_time` or `rss_bytes` is `None`, `reading` says why:

| | macOS | Linux |
|---|---|---|
| `Full` | all are there | all are there |
| `Zombie`: exited or exiting, not reaped by its parent yet | all `None` | all are there (`rss_bytes` 0) |
| `Refused`: runs, but not the caller's to read | all `None`: another user's process, unless the caller is root | never: see below |
| `Unavailable`: no usable value, for another reason | `proc_pidinfo` failed otherwise, a CPU time that can't be converted, or `proc_pid_rusage` failed: `reaped_cpu_time` alone is `None` | `rss_bytes` is `None`: the main thread ended before the others |

`process(pid)` gives `Ok(None)` for a process that is gone, for pid 0 and for a negative pid cast to `u32`. For
a process that exists but whose files Linux refuses or hides (`hidepid`), it gives `Err(Error::Refused)`.

A process that exits and is reaped while the table is read is left out, not an error; so is, on Linux, one that
`hidepid` hides or whose files are refused. A snapshot is not atomic, so `ancestors` and `descendants` stop at a loop
a reused pid can make.

## Cost

One snapshot on macOS costs **0.69 ms of CPU** for 753 processes, 458 of them with CPU time and RSS.
Measured on 2026-12-21 at 03:06 UTC on an Apple M3 Max, macOS 26.6.2, 1-minute load about 4.6, three
runs of 200 snapshots (0.674 to 0.690 ms):

```bash
cargo run --release --example snapshot_cost 200
```

`process(pid)` costs **0.44 µs of CPU** where macOS gives the task info, and **11 µs** where it refuses it (pid 1,
not as root), so for many processes take a snapshot. Medians of seven runs of 20,000 calls on
2026-12-22 at 18:47 UTC, same Mac and macOS, 1-minute load about 16; the command above prints them too.

`reaped_cpu_time` came after those numbers, and is a second call for each process on macOS. It takes a snapshot of
some 1,430 processes, 1,090 of them with CPU time, from **1.70 to 2.44 ms of CPU**, and `process(pid)` from 0.42 to
0.77 µs. Medians of seven runs of each version in turn (1.60 to 3.30 ms before, 2.32 to 3.59 after) with the command
above, on 2026-12-28 at 17:56 UTC on a 16-core Apple silicon Mac, macOS 27.3.1, 1-minute load about 29. On Linux it is two more
fields of a line that was read already.

One snapshot on Linux costs **10.9 ms of CPU** for 684 processes, about 16 µs each, and **0.88 ms** for 83, about
11 µs each, all with CPU time and RSS. `process(pid)` costs about **11 µs**, for itself and for pid 1. Medians of five
runs (9.5 to 11.4 ms of 300 snapshots, 0.74 to 0.98 ms of 1,000; `process(pid)` from the 83-process runs, 100,000
calls each) on 2026-12-25 at 02:17 UTC, as root on a cloud VM with 4 virtual CPUs (Intel Xeon at 2.30 GHz),
Ubuntu 24.04.5, Linux 6.18.44, 1-minute load under 1. The second command adds 600 idle processes:

```bash
cargo run --release --example snapshot_cost 1000
bash -c 'for i in {1..600}; do sleep 45 & done; cargo run --release --example snapshot_cost 300; kill $(jobs -p)'
```
