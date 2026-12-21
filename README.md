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
let job = kae_spectra_proc::group(&table, 4242);         // a process group
```

A `Process` has `pid`, `ppid`, `pgid`, `uid` (real), `start_time`, `cpu_time` (user plus system),
`rss_bytes` and `command` (the short name). `(pid, start_time)` names one process until the host
reboots: pids are reused, the pair isn't.

| | macOS | Linux |
|---|---|---|
| The list | `sysctl kern.proc.all` (`struct kinfo_proc`, what `ps` reads) | the numeric directories of `/proc` |
| Per process | `proc_pidinfo(PROC_PIDTASKALLINFO)` | `/proc/<pid>/stat` and `status` |
| `start_time` from | the Unix epoch | the boot |
| `cpu_time` | Mach ticks × `mach_timebase_info` (125/3 ns on Apple Silicon) | clock ticks ÷ `sysconf(_SC_CLK_TCK)` |
| `command` | `pbi_name` (32 bytes), else `p_comm` (16) | `comm` (15) |
| `cpu_time`, `rss_bytes` are `None` | for other users' processes unless root, and zombies | never |

A process that exits while the table is read is left out, not an error; so is, on Linux, one that
`hidepid` hides or whose files are refused. A snapshot is not atomic, so `descendants` stops at a loop
a reused pid can make.

## Cost

One snapshot on macOS costs **0.69 ms of CPU** for 753 processes, 458 of them with CPU time and RSS.
Measured on 2026-12-21 at 03:06 UTC on an Apple M3 Max, macOS 26.6.2, 1-minute load about 4.6, three
runs of 200 snapshots (0.674 to 0.690 ms):

```bash
cargo run --release --example snapshot_cost 200
```

Linux has not been measured yet.
