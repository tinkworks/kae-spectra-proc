//! macOS: every process from `sysctl kern.proc` (src/kinfo.rs), and for each the task info from
//! `proc_pidinfo` and the CPU time of its ended children from `proc_pid_rusage`, which macOS gives only for
//! the caller's own processes unless it runs as root.

use std::ffi::c_char;
use std::io;
use std::time::Duration;

use crate::kinfo::{self, NoTask, Row, Settled};
use crate::{Error, Process, Reading, convert, sys};

pub(crate) fn snapshot() -> Result<Vec<Process>, Error> {
    let timebase = sys::timebase();
    let mut rows = kinfo::parse(&sys::kinfo_all().map_err(Error::List)?).map_err(bad_record)?;
    rows.sort_unstable_by_key(|r| r.pid);
    rows.dedup_by_key(|r| r.pid);
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.extend(read(row, timebase)?);
    }
    Ok(out)
}

pub(crate) fn process(pid: u32) -> Result<Option<Process>, Error> {
    // The task info has every field and costs far less than the record (README), which is read only for
    // a process that macOS gives no task info for.
    if let Ok(all) = task(pid) {
        return Ok(Some(full(&all, reaped(pid), sys::timebase())));
    }
    match record(pid)? {
        Some(row) => read(row, sys::timebase()),
        None => Ok(None),
    }
}

/// The record of `pid`; `None` for pid 0, the kernel's task, which `snapshot` leaves out too.
fn record(pid: u32) -> Result<Option<Row>, Error> {
    let Some(id) = i32::try_from(pid).ok().filter(|&id| id > 0) else { return Ok(None) };
    kinfo::one(&sys::kinfo_pid(id).map_err(Error::List)?, pid).map_err(bad_record)
}

fn bad_record(reason: &'static str) -> Error {
    Error::List(io::Error::new(io::ErrorKind::InvalidData, reason))
}

/// The task info of `pid`, or why there is none.
fn task(pid: u32) -> Result<Box<libc::proc_taskallinfo>, NoTask> {
    // 0 is the kernel's task; one past `i32::MAX` is no pid.
    let id = i32::try_from(pid).ok().filter(|&id| id > 0).ok_or(NoTask::NotLive)?;
    let all = sys::task_all_info(id)?;
    if all.pbsd.pbi_pid == pid { Ok(all) } else { Err(NoTask::Other) }
}

/// The user and system ticks of the ended children `pid` waited for: a call of its own, which the task info
/// doesn't have.
fn reaped(pid: u32) -> Option<(u64, u64)> {
    sys::reaped_ticks(i32::try_from(pid).ok().filter(|&id| id > 0)?)
}

/// The process `row` names, with its task info when macOS gives it; `None` when it is gone.
fn read(row: Row, timebase: Option<(u32, u32)>) -> Result<Option<Process>, Error> {
    Ok(match kinfo::settle(row, task, record)? {
        Settled::Gone => None,
        Settled::Read(all) => Some(full(&all, reaped(all.pbsd.pbi_pid), timebase)),
        Settled::RecordOnly(row, reading) => Some(Process {
            pid: row.pid,
            ppid: row.ppid,
            pgid: row.pgid,
            uid: row.uid,
            start_time: since_epoch(row.start_sec, u64::from(row.start_usec)),
            cpu_time: None,
            reaped_cpu_time: None,
            rss_bytes: None,
            reading,
            command: row.comm,
        }),
    })
}

fn since_epoch(sec: u64, usec: u64) -> Duration {
    Duration::from_secs(sec).saturating_add(Duration::from_micros(usec))
}

/// The process `all` describes, with the `reaped` user and system ticks of its ended children.
fn full(all: &libc::proc_taskallinfo, reaped: Option<(u64, u64)>, timebase: Option<(u32, u32)>) -> Process {
    let (bsd, task) = (&all.pbsd, &all.ptinfo);
    let time = |(user, system): (u64, u64)| {
        let (numer, denom) = timebase?;
        convert::mach_ticks(user.checked_add(system)?, numer, denom)
    };
    let cpu_time = time((task.pti_total_user, task.pti_total_system));
    let reaped_cpu_time = reaped.and_then(time);
    Process {
        pid: bsd.pbi_pid,
        ppid: bsd.pbi_ppid,
        pgid: bsd.pbi_pgid,
        uid: bsd.pbi_ruid,
        start_time: since_epoch(bsd.pbi_start_tvsec, bsd.pbi_start_tvusec),
        cpu_time,
        reaped_cpu_time,
        rss_bytes: Some(task.pti_resident_size),
        reading: if cpu_time.is_some() && reaped_cpu_time.is_some() { Reading::Full } else { Reading::Unavailable },
        command: short_name(&bsd.pbi_name, &bsd.pbi_comm),
    }
}

/// `name` up to its first NUL, or `comm` when `name` is empty.
fn short_name(name: &[c_char], comm: &[c_char]) -> String {
    let bytes = |s: &[c_char]| -> Vec<u8> { s.iter().map(|&c| c.cast_unsigned()).take_while(|&b| b != 0).collect() };
    let name = bytes(name);
    let chosen = if name.is_empty() { bytes(comm) } else { name };
    String::from_utf8_lossy(&chosen).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(s: &[u8], len: usize) -> Vec<c_char> {
        let mut v: Vec<c_char> = s.iter().map(|&b| b.cast_signed()).collect();
        v.resize(len, 0);
        v
    }

    #[test]
    fn a_cpu_time_that_cannot_be_converted_is_unavailable() {
        let all = sys::task_all_info(i32::try_from(std::process::id()).unwrap()).unwrap();
        let p = full(&all, Some((1, 1)), None);
        assert_eq!((p.cpu_time, p.reaped_cpu_time, p.reading), (None, None, Reading::Unavailable));
        assert!(p.rss_bytes.is_some());
        let p = full(&all, Some((2, 3)), Some((1, 1)));
        assert_eq!((p.reaped_cpu_time, p.reading), (Some(Duration::from_nanos(5)), Reading::Full));
    }

    #[test]
    fn no_time_of_ended_children_leaves_the_rest_and_says_so() {
        let all = sys::task_all_info(i32::try_from(std::process::id()).unwrap()).unwrap();
        for reaped in [None, Some((u64::MAX, 1))] {
            let p = full(&all, reaped, Some((1, 1)));
            assert_eq!((p.cpu_time.is_some(), p.reaped_cpu_time, p.reading), (true, None, Reading::Unavailable));
        }
    }

    #[test]
    fn the_long_name_wins_over_comm() {
        assert_eq!(short_name(&chars(b"Google Chrome Helper (GPU)", 32), &chars(b"Google Chrome H", 16)), "Google Chrome Helper (GPU)");
    }

    #[test]
    fn comm_when_the_name_is_empty() {
        assert_eq!(short_name(&chars(b"", 32), &chars(b"launchd", 16)), "launchd");
    }

    #[test]
    fn a_name_without_nul_uses_every_byte() {
        assert_eq!(short_name(&chars(&[b'x'; 32], 32), &chars(b"", 16)), "x".repeat(32));
    }

    #[test]
    fn bytes_that_are_not_utf8_are_replaced() {
        assert_eq!(short_name(&chars(&[b'a', 0xff], 32), &chars(b"", 16)), "a\u{fffd}");
    }
}
