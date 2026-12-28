//! The process table for macOS and Linux: pid, parent, process group, user, start time, CPU time and
//! resident size of every process, from `sysctl kern.proc` and libproc on macOS and `/proc` on Linux,
//! with the trees over it.
//!
//! ```
//! # fn main() -> Result<(), kae_spectra_proc::Error> {
//! let table = kae_spectra_proc::snapshot()?;
//! let me = kae_spectra_proc::process(std::process::id())?.expect("this process is running");
//! assert!(table.iter().any(|p| p.pid == me.pid));
//! let _mine = kae_spectra_proc::descendants(&table, me.pid);
//! # Ok(())
//! # }
//! ```
//!
//! A snapshot is not atomic: processes start and exit while it is read. One that exits mid-read is
//! left out, not an error. Where a number is `None`, [`Process::reading`] says why.

mod convert;
#[cfg(target_os = "macos")]
mod darwin;
mod error;
#[cfg(any(target_os = "macos", test))]
mod kinfo;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "linux", test))]
mod procfs;
mod rate;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod sys;
mod tree;

use std::time::Duration;

pub use error::Error;
pub use rate::cpu_rates;
pub use tree::{ancestors, children, descendants, group};

/// How much of a process the system gave, and so why [`Process::cpu_time`], [`Process::reaped_cpu_time`] or
/// [`Process::rss_bytes`] is `None`. Where any is, this is not [`Reading::Full`]. A process that is gone has
/// no `Process`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Reading {
    /// Everything.
    Full,
    /// The process has exited, or is exiting, and stays in the table until its parent waits for it. On
    /// macOS the CPU times and `rss_bytes` are `None`; on Linux they are there: its last CPU times, and 0 bytes.
    Zombie,
    /// It runs, but the system refuses the caller its CPU times and `rss_bytes`: on macOS, for another
    /// user's process unless the caller is root. Asking again gives the same while both keep their user.
    /// Never on Linux: see [`Error::Refused`].
    Refused,
    /// It runs and nothing was refused, but the system gave no usable value: on Linux no `rss_bytes` for
    /// a process whose main thread ended before its other threads; on macOS a failure of `proc_pidinfo`
    /// that is neither a refusal nor an exit, a CPU time that can't be converted, or no `reaped_cpu_time`
    /// alone, as for a process that exits and is waited for between the two calls.
    Unavailable,
}

/// One process, as read at one moment.
///
/// `(pid, start_time)` names a process for as long as the host stays up: a pid is reused, the pair is
/// not. Built by [`snapshot`] and [`process`]; its fields are public so that tests can build their
/// own tables for [`ancestors`], [`children`], [`descendants`], [`group`] and [`cpu_rates`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Process {
    /// The process id.
    pub pid: u32,
    /// The parent's pid; 0 for a process without one (pid 1, and on Linux the kernel's `kthreadd`).
    pub ppid: u32,
    /// The process group id.
    pub pgid: u32,
    /// The real user id.
    pub uid: u32,
    /// When the process started, from an origin fixed for this host until it reboots: the boot on
    /// Linux (`/proc/<pid>/stat`'s `starttime`), the Unix epoch on macOS (`pbi_start_tvsec`). Compare
    /// values from one host, never across hosts or platforms.
    pub start_time: Duration,
    /// User plus system CPU time, threads that exited included. On macOS, Mach ticks converted with
    /// `mach_timebase_info` (125/3 ns a tick on Apple Silicon); on Linux, clock ticks
    /// (`sysconf(_SC_CLK_TCK)`). `None` where the system gave none: `reading` says why.
    pub cpu_time: Option<Duration>,
    /// User plus system CPU time of its children that have ended and that it waited for, and of theirs,
    /// from the same clock as `cpu_time`: all that is left of a process that ran between two snapshots. When
    /// it waits for a child, everything that child used is added at once, what earlier snapshots
    /// showed as the child's `cpu_time` and `reaped_cpu_time` included. A child that outlives it is never in it.
    ///
    /// The kernels differ in two cases. While it ignores `SIGCHLD`, a child that ends is not in it on Linux, and
    /// is in it twice on macOS. When it calls `exec`, macOS starts it again at 0, with the same
    /// `start_time` and `cpu_time`, and what it had is in no process's from then on: a later value can be less
    /// than an earlier one, so subtract with `checked_sub` or `saturating_sub`.
    ///
    /// `None` where the system gave none: `reading` says why.
    pub reaped_cpu_time: Option<Duration>,
    /// Resident memory in bytes. `None` where the system gave none: `reading` says why.
    pub rss_bytes: Option<u64>,
    /// Whether that is all of it, and if not, why: a zombie, a refusal, or no usable value.
    pub reading: Reading,
    /// The short name: `comm` on Linux (at most 15 bytes), `pbi_name` on macOS (at most 32 bytes,
    /// `pbi_comm` when empty). Bytes that are not UTF-8 are replaced.
    pub command: String,
}

/// Every process the caller can see, in pid order.
///
/// On Linux a process hidden by `hidepid` or whose files the caller may not read is left out; ask
/// [`process`] for its pid to tell it from one that is gone.
pub fn snapshot() -> Result<Vec<Process>, Error> {
    #[cfg(target_os = "macos")]
    return darwin::snapshot();
    #[cfg(target_os = "linux")]
    return linux::snapshot();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    return Err(Error::Unsupported);
}

/// One process, or `None` if no process has that pid (or it exited while being read).
///
/// `None` too for pid 0, which is the kernel's, for a pid past `i32::MAX`, which is what a negative
/// `pid_t` becomes when cast to `u32`, and on Linux for a thread id that is not its process's pid.
/// If the pid is reused while it is read, the answer on macOS is the process that has it now, or, as
/// `reaped_cpu_time` is read last by a call of its own, the process before with the `reaped_cpu_time` of the
/// new one; on Linux, where `stat` and then `status` are read, it can be the process before with the `uid`
/// of the new one. Compare `start_time` to know whether it is the one you meant; it doesn't show such a mix.
///
/// # Errors
///
/// [`Error::Refused`] on Linux for a process that exists but whose files are refused or hidden, and for
/// the id of a thread of a hidden one.
pub fn process(pid: u32) -> Result<Option<Process>, Error> {
    #[cfg(target_os = "macos")]
    return darwin::process(pid);
    #[cfg(target_os = "linux")]
    return linux::process(pid);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    return {
        let _ = pid;
        Err(Error::Unsupported)
    };
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod live;
