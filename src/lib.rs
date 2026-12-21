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
//! left out, not an error. A field the system refuses for another user's process is `None` (see
//! [`Process`]).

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
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod sys;
mod tree;

use std::time::Duration;

pub use error::Error;
pub use tree::{children, descendants, group};

/// One process, as read at one moment.
///
/// `(pid, start_time)` names a process for as long as the host stays up: a pid is reused, the pair is
/// not. Built by [`snapshot`] and [`process`]; its fields are public so that tests can build their
/// own tables for [`children`], [`descendants`] and [`group`].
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
    /// (`sysconf(_SC_CLK_TCK)`). `None` where the system refuses it: on macOS, another user's process
    /// (unless running as root), and a zombie.
    pub cpu_time: Option<Duration>,
    /// Resident memory in bytes. `None` where `cpu_time` is.
    pub rss_bytes: Option<u64>,
    /// The short name: `comm` on Linux (at most 15 bytes), `pbi_name` on macOS (at most 32 bytes,
    /// `pbi_comm` when empty). Bytes that are not UTF-8 are replaced.
    pub command: String,
}

/// Every process the caller can see, in pid order.
///
/// On Linux a process hidden by `hidepid` or whose files the caller may not read is left out.
pub fn snapshot() -> Result<Vec<Process>, Error> {
    #[cfg(target_os = "macos")]
    return darwin::snapshot();
    #[cfg(target_os = "linux")]
    return linux::snapshot();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    return Err(Error::Unsupported);
}

/// One process, or `None` if no process has that pid (or it exited while being read). On Linux a
/// thread id that is not its process's pid is `None` too.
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
