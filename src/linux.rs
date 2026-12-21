//! Linux: the numeric directories of `/proc`, each read from its `stat` and `status` (src/procfs.rs).

use std::{fs, io};

use crate::{Error, Process, convert, procfs, sys};

#[derive(Clone, Copy)]
struct Units {
    hz: u64,
    page: u64,
}

fn units() -> Result<Units, Error> {
    Ok(Units {
        hz: sys::clock_ticks_per_second().ok_or(Error::System("_SC_CLK_TCK"))?,
        page: sys::page_size().ok_or(Error::System("_SC_PAGESIZE"))?,
    })
}

pub(crate) fn snapshot() -> Result<Vec<Process>, Error> {
    let units = units()?;
    let mut out = Vec::new();
    for entry in fs::read_dir("/proc").map_err(Error::List)? {
        let entry = entry.map_err(Error::List)?;
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        if let Some(p) = read(pid, units)? {
            out.push(p);
        }
    }
    out.sort_unstable_by_key(|p| p.pid);
    Ok(out)
}

pub(crate) fn process(pid: u32) -> Result<Option<Process>, Error> {
    if pid == 0 {
        return Ok(None);
    }
    read(pid, units()?)
}

/// `None` when the process is gone or its files are refused: it exited, the pid names a thread,
/// or `hidepid` hides it.
fn read(pid: u32, units: Units) -> Result<Option<Process>, Error> {
    let Some(stat) = read_file(pid, "stat")? else { return Ok(None) };
    let Some(status) = read_file(pid, "status")? else { return Ok(None) };
    let parse_error = |file, reason| Error::Parse { pid, file, reason };
    let stat = procfs::parse_stat(&stat).map_err(|r| parse_error("stat", r))?;
    let status = procfs::parse_status(&status).map_err(|r| parse_error("status", r))?;
    if status.tgid != pid || stat.pid != pid {
        // A thread's directory, readable though `/proc` doesn't list it.
        return Ok(None);
    }
    let ticks = |t: u64| convert::clock_ticks(t, units.hz);
    Ok(Some(Process {
        pid,
        ppid: stat.ppid,
        pgid: stat.pgrp,
        uid: status.uid,
        start_time: ticks(stat.starttime).ok_or_else(|| parse_error("stat", "starttime out of range"))?,
        cpu_time: Some(
            stat.utime.checked_add(stat.stime).and_then(ticks).ok_or_else(|| parse_error("stat", "utime + stime out of range"))?,
        ),
        rss_bytes: Some(stat.rss_pages.checked_mul(units.page).ok_or_else(|| parse_error("stat", "rss out of range"))?),
        command: stat.comm,
    }))
}

/// The bytes of `/proc/<pid>/<file>`, or `None` if the process is gone or the read was refused.
fn read_file(pid: u32, file: &'static str) -> Result<Option<Vec<u8>>, Error> {
    match fs::read(format!("/proc/{pid}/{file}")) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if gone_or_refused(&e) => Ok(None),
        Err(source) => Err(Error::Read { pid, file, source }),
    }
}

fn gone_or_refused(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) || e.raw_os_error() == Some(libc::ESRCH)
}
