//! Linux: the numeric directories of `/proc`, each read from its `stat` and `status` (src/procfs.rs).

use std::fs;

use crate::procfs::{self, Look, Units};
use crate::{Error, Process, sys};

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
        if let Look::Seen(p) = look(pid, units)? {
            out.push(p);
        }
    }
    out.sort_unstable_by_key(|p| p.pid);
    Ok(out)
}

pub(crate) fn process(pid: u32) -> Result<Option<Process>, Error> {
    if pid == 0 || i32::try_from(pid).is_err() {
        return Ok(None);
    }
    let units = units()?;
    procfs::settle(pid, || look(pid, units), || sys::exists(pid))
}

fn look(pid: u32, units: Units) -> Result<Look, Error> {
    procfs::look(pid, units, |file| fs::read(format!("/proc/{pid}/{file}")))
}
