//! Every system call this crate makes that Rust's standard library doesn't: the only module with
//! `unsafe`. Each wrapper is safe to call and returns plain values.
#![expect(unsafe_code, reason = "the FFI boundary: sysctl, libproc and Mach on macOS, sysconf on Linux")]

#[cfg(target_os = "macos")]
pub(crate) use darwin::*;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;

#[cfg(target_os = "macos")]
mod darwin {
    use std::ffi::{c_int, c_void};
    use std::io;
    use std::mem::{MaybeUninit, size_of};
    use std::sync::OnceLock;

    use crate::kinfo::{self, NoTask};

    // PROC_PIDTASKALLINFO_SIZE of <sys/proc_info.h>, measured with `sizeof` on 2026-12-22, macOS 26.6.2, arm64.
    const _: () = assert!(size_of::<libc::proc_taskallinfo>() == 232);

    /// The `struct kinfo_proc` records of every process (`sysctl kern.proc.all`), as bytes for
    /// src/kinfo.rs to read: what `ps` reads, and not refused for other users' processes.
    pub(crate) fn kinfo_all() -> io::Result<Vec<u8>> {
        sysctl_bytes(&mut [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_ALL, 0])
    }

    /// The `struct kinfo_proc` of `pid` (`sysctl kern.proc.pid.<pid>`), as the bytes the kernel says it
    /// wrote: none if there is no such process. A record larger than `kinfo::SIZE` is an error (`ENOMEM`).
    pub(crate) fn kinfo_pid(pid: c_int) -> io::Result<Vec<u8>> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid];
        let mut buf = vec![0_u8; kinfo::SIZE];
        let mut len: libc::size_t = buf.len();
        // SAFETY: `mib` holds the 4 valid ints it is said to; `buf` has `len` writable bytes and `len`
        // says so; the kernel writes at most that and sets `len` to what it wrote; nothing is set (null
        // new value, size 0).
        let rc = unsafe { libc::sysctl(mib.as_mut_ptr(), 4, buf.as_mut_ptr().cast::<c_void>(), &raw mut len, std::ptr::null_mut(), 0) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        buf.truncate(len);
        Ok(buf)
    }

    /// The value of a sysctl whose size changes between calls: asks the size, then reads with room
    /// to spare, again if it outgrew that.
    fn sysctl_bytes(mib: &mut [c_int]) -> io::Result<Vec<u8>> {
        let names = libc::c_uint::try_from(mib.len()).map_err(io::Error::other)?;
        for _ in 0..8 {
            let mut len: libc::size_t = 0;
            // SAFETY: `mib` holds `names` valid ints; a null old-value pointer asks only for the size,
            // written to `len`; nothing is set (null new value, size 0).
            let rc = unsafe { libc::sysctl(mib.as_mut_ptr(), names, std::ptr::null_mut(), &raw mut len, std::ptr::null_mut(), 0) };
            if rc != 0 {
                return Err(io::Error::last_os_error());
            }
            // Room for 64 more records, the processes that start between the calls.
            len = len.saturating_add(64 * kinfo::SIZE);
            let mut buf = vec![0_u8; len];
            // SAFETY: `buf` has `len` writable bytes and `len` says so; the kernel writes at most that
            // and sets `len` to what it wrote.
            let rc =
                unsafe { libc::sysctl(mib.as_mut_ptr(), names, buf.as_mut_ptr().cast::<c_void>(), &raw mut len, std::ptr::null_mut(), 0) };
            if rc == 0 {
                buf.truncate(len);
                return Ok(buf);
            }
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::ENOMEM) {
                return Err(e);
            }
        }
        Err(io::Error::other("the process list kept growing faster than it was read"))
    }

    /// The task and BSD info of `pid` (`PROC_PIDTASKALLINFO`), or why there is none: it is refused
    /// (another user's process, unless running as root), or the process is a zombie or gone.
    pub(crate) fn task_all_info(pid: c_int) -> Result<Box<libc::proc_taskallinfo>, NoTask> {
        let size = c_int::try_from(size_of::<libc::proc_taskallinfo>()).map_err(|_| NoTask::Other)?;
        let mut info = Box::new(MaybeUninit::<libc::proc_taskallinfo>::zeroed());
        // SAFETY: `info` is a zeroed, writable `proc_taskallinfo` of `size` bytes, the struct
        // PROC_PIDTASKALLINFO fills, and the kernel writes at most `size` bytes.
        let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTASKALLINFO, 0, info.as_mut_ptr().cast::<c_void>(), size) };
        if n <= 0 {
            return Err(NoTask::from_errno(io::Error::last_os_error().raw_os_error()));
        }
        if n != size {
            return Err(NoTask::Other);
        }
        // SAFETY: the kernel filled all `size` bytes; the struct is integers and arrays of them, for
        // which any bit pattern is valid.
        Ok(unsafe { info.assume_init() })
    }

    /// The user and system CPU time, in Mach ticks, of the ended children `pid` waited for, and of theirs
    /// (`proc_pid_rusage`, `RUSAGE_INFO_V1`). `None` when the call fails, as for a process that is gone or
    /// another user's; a zombie's are still there.
    pub(crate) fn reaped_ticks(pid: c_int) -> Option<(u64, u64)> {
        let mut info = MaybeUninit::<libc::rusage_info_v1>::zeroed();
        // SAFETY: `info` is a zeroed, writable `rusage_info_v1`, the struct flavor RUSAGE_INFO_V1 fills. The
        // `rusage_info_t *` parameter is the buffer itself, cast (<libproc.h>), not a pointer to one.
        let rc = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V1, info.as_mut_ptr().cast::<libc::rusage_info_t>()) };
        if rc != 0 {
            return None;
        }
        // SAFETY: the call succeeded and filled the struct, which is integers, for which any bit pattern
        // is valid.
        let info = unsafe { info.assume_init() };
        Some((info.ri_child_user_time, info.ri_child_system_time))
    }

    /// `mach_timebase_info_data_t`. libc deprecates its own copy for the `mach2` crate.
    #[repr(C)]
    struct MachTimebaseInfo {
        numer: u32,
        denom: u32,
    }

    unsafe extern "C" {
        fn mach_timebase_info(info: *mut MachTimebaseInfo) -> c_int;
    }

    /// `(numer, denom)`: a Mach tick is `numer / denom` nanoseconds. Read once; `None` if the call
    /// fails or gives a zero.
    pub(crate) fn timebase() -> Option<(u32, u32)> {
        static TIMEBASE: OnceLock<Option<(u32, u32)>> = OnceLock::new();
        *TIMEBASE.get_or_init(|| {
            let mut info = MachTimebaseInfo { numer: 0, denom: 0 };
            // SAFETY: `info` is a valid, writable mach_timebase_info_data_t.
            let kr = unsafe { mach_timebase_info(&raw mut info) };
            (kr == 0 && info.numer != 0 && info.denom != 0).then_some((info.numer, info.denom))
        })
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::OnceLock;

    fn sysconf(name: libc::c_int) -> Option<u64> {
        // SAFETY: sysconf takes any name and returns -1 for one it doesn't know.
        let v = unsafe { libc::sysconf(name) };
        u64::try_from(v).ok().filter(|&v| v > 0)
    }

    /// Clock ticks a second (`_SC_CLK_TCK`, `USER_HZ`), the unit of `/proc/<pid>/stat`'s times.
    pub(crate) fn clock_ticks_per_second() -> Option<u64> {
        static HZ: OnceLock<Option<u64>> = OnceLock::new();
        *HZ.get_or_init(|| sysconf(libc::_SC_CLK_TCK))
    }

    /// Bytes a page (`_SC_PAGESIZE`), the unit of `/proc/<pid>/stat`'s `rss`.
    pub(crate) fn page_size() -> Option<u64> {
        static PAGE: OnceLock<Option<u64>> = OnceLock::new();
        *PAGE.get_or_init(|| sysconf(libc::_SC_PAGESIZE))
    }
}

/// Whether a process has `pid`, the caller's to signal or not: `kill` with signal 0, which sends none.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn exists(pid: u32) -> bool {
    let Some(pid) = i32::try_from(pid).ok().filter(|&pid| pid > 0) else { return false };
    // SAFETY: kill takes any pid and signal number; signal 0 only checks, and `pid` names no group.
    let rc = unsafe { libc::kill(pid, 0) };
    // Any other error than ESRCH, such as a security module's EACCES, is about a process that is there.
    rc == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// The calling process as libc sees it, for the live tests to compare with.
#[cfg(test)]
pub(crate) mod own {
    use std::time::Duration;

    pub(crate) fn pgid() -> u32 {
        // SAFETY: getpgrp has no preconditions and cannot fail.
        u32::try_from(unsafe { libc::getpgrp() }).unwrap()
    }

    pub(crate) fn ppid() -> u32 {
        // SAFETY: getppid has no preconditions and cannot fail.
        u32::try_from(unsafe { libc::getppid() }).unwrap()
    }

    pub(crate) fn uid() -> u32 {
        // SAFETY: getuid has no preconditions and cannot fail.
        unsafe { libc::getuid() }
    }

    /// User plus system CPU time of this process (`getrusage(RUSAGE_SELF)`).
    pub(crate) fn cpu_time() -> Duration {
        usage(libc::RUSAGE_SELF)
    }

    /// That of the ended children it waited for, and of theirs (`getrusage(RUSAGE_CHILDREN)`).
    pub(crate) fn reaped_cpu_time() -> Duration {
        usage(libc::RUSAGE_CHILDREN)
    }

    fn usage(who: libc::c_int) -> Duration {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: `usage` is a zeroed, writable rusage, the struct getrusage fills.
        let rc = unsafe { libc::getrusage(who, usage.as_mut_ptr()) };
        assert_eq!(rc, 0, "getrusage");
        // SAFETY: getrusage succeeded and filled the struct, which holds only integers.
        let usage = unsafe { usage.assume_init() };
        let tv = |t: libc::timeval| {
            Duration::from_secs(u64::try_from(t.tv_sec).unwrap()) + Duration::from_micros(u64::try_from(t.tv_usec).unwrap())
        };
        tv(usage.ru_utime) + tv(usage.ru_stime)
    }

    /// Sends SIGKILL to process group `pgid`; a group that is already gone is no error.
    pub(crate) fn kill_group(pgid: u32) {
        // SAFETY: killpg takes any group id and signal number; it only sends a signal.
        let _ = unsafe { libc::killpg(i32::try_from(pgid).unwrap(), libc::SIGKILL) };
    }
}
