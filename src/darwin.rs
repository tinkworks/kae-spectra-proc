//! macOS: every process from `sysctl kern.proc` (src/kinfo.rs), and for each the task info from
//! `proc_pidinfo`, which macOS gives only for the caller's own processes unless it runs as root.

use std::ffi::c_char;
use std::io;
use std::time::Duration;

use crate::kinfo::{self, Row};
use crate::{Error, Process, convert, sys};

pub(crate) fn snapshot() -> Result<Vec<Process>, Error> {
    let timebase = sys::timebase();
    let mut rows = rows(&sys::kinfo_all().map_err(Error::List)?)?;
    rows.sort_unstable_by_key(|r| r.pid);
    rows.dedup_by_key(|r| r.pid);
    Ok(rows.into_iter().filter_map(|row| read(row, timebase)).collect())
}

pub(crate) fn process(pid: u32) -> Result<Option<Process>, Error> {
    // pid 0 is the kernel's task, which `snapshot` leaves out too.
    let Ok(pid) = i32::try_from(pid) else { return Ok(None) };
    if pid <= 0 {
        return Ok(None);
    }
    let rows = rows(&sys::kinfo_pid(pid).map_err(Error::List)?)?;
    Ok(rows.into_iter().next().and_then(|row| read(row, sys::timebase())))
}

fn rows(buf: &[u8]) -> Result<Vec<Row>, Error> {
    kinfo::parse(buf).map_err(|reason| Error::List(io::Error::new(io::ErrorKind::InvalidData, reason)))
}

/// The process `row` names, with its task info when macOS gives it; `None` when the pid now names
/// another process (it exited and the pid was reused between the two reads).
fn read(row: Row, timebase: Option<(u32, u32)>) -> Option<Process> {
    let start_time = Duration::from_secs(row.start_sec).saturating_add(Duration::from_micros(u64::from(row.start_usec)));
    let all = if row.zombie { None } else { i32::try_from(row.pid).ok().and_then(sys::task_all_info) };
    let Some(all) = all else {
        return Some(Process {
            pid: row.pid,
            ppid: row.ppid,
            pgid: row.pgid,
            uid: row.uid,
            start_time,
            cpu_time: None,
            rss_bytes: None,
            command: row.comm,
        });
    };
    let (bsd, task) = (&all.pbsd, &all.ptinfo);
    let started = Duration::from_secs(bsd.pbi_start_tvsec).saturating_add(Duration::from_micros(bsd.pbi_start_tvusec));
    if bsd.pbi_pid != row.pid || started != start_time {
        return None;
    }
    let cpu_time =
        timebase.and_then(|(numer, denom)| convert::mach_ticks(task.pti_total_user.checked_add(task.pti_total_system)?, numer, denom));
    Some(Process {
        pid: bsd.pbi_pid,
        ppid: bsd.pbi_ppid,
        pgid: bsd.pbi_pgid,
        uid: bsd.pbi_ruid,
        start_time,
        cpu_time,
        rss_bytes: Some(task.pti_resident_size),
        command: short_name(&bsd.pbi_name, &bsd.pbi_comm),
    })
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
