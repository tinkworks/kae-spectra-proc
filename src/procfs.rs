//! Parsers of Linux's `/proc/<pid>/stat` and `/proc/<pid>/status` (proc(5)). Pure, so tested on every
//! platform.
#![deny(clippy::arithmetic_side_effects)]

use std::io;

use crate::{Error, Process, Reading, convert};

/// The fields of `/proc/<pid>/stat` this crate reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stat {
    pub(crate) pid: u32,
    pub(crate) comm: String,
    /// The state's letter: `R`, `S`, `Z`, ...
    pub(crate) state: u8,
    pub(crate) ppid: u32,
    pub(crate) pgrp: u32,
    /// Clock ticks in user mode.
    pub(crate) utime: u64,
    /// Clock ticks in kernel mode.
    pub(crate) stime: u64,
    /// Clock ticks in user mode of the children it waited for, and of theirs.
    pub(crate) cutime: u64,
    /// The same in kernel mode.
    pub(crate) cstime: u64,
    /// Threads, an ended main thread included.
    pub(crate) threads: u64,
    /// Clock ticks after boot when the process started.
    pub(crate) starttime: u64,
    /// Resident pages.
    pub(crate) rss_pages: u64,
}

/// The fields of `/proc/<pid>/status` this crate reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Status {
    /// The thread group id: the pid of the process a thread belongs to.
    pub(crate) tgid: u32,
    /// The real user id, the first of `Uid:`'s four.
    pub(crate) uid: u32,
}

/// The units of `/proc/<pid>/stat`: clock ticks a second and bytes a page.
#[derive(Clone, Copy)]
pub(crate) struct Units {
    pub(crate) hz: u64,
    pub(crate) page: u64,
}

/// What one look at `/proc/<pid>/` found.
#[derive(Debug)]
pub(crate) enum Look {
    Seen(Process),
    /// A thread's directory, readable though `/proc` doesn't list it.
    Thread,
    /// The process is gone, or `hidepid=2` hides it: the files look the same.
    Absent,
    /// The files are there and refused (`hidepid=1`).
    Refused,
}

/// Reads process `pid` from what `file` gives for `stat` and `status`.
pub(crate) fn look(pid: u32, units: Units, mut file: impl FnMut(&'static str) -> io::Result<Vec<u8>>) -> Result<Look, Error> {
    let mut read = |name: &'static str| match file(name) {
        Ok(bytes) => Ok(Ok(bytes)),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(Err(Look::Refused)),
        // ESRCH: it exited after the file was opened.
        Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH) => Ok(Err(Look::Absent)),
        Err(source) => Err(Error::Read { pid, file: name, source }),
    };
    let stat = match read("stat")? {
        Ok(bytes) => bytes,
        Err(nothing) => return Ok(nothing),
    };
    let status = match read("status")? {
        Ok(bytes) => bytes,
        Err(nothing) => return Ok(nothing),
    };
    let parse_error = |file, reason| Error::Parse { pid, file, reason };
    let stat = parse_stat(&stat).map_err(|r| parse_error("stat", r))?;
    let status = parse_status(&status).map_err(|r| parse_error("status", r))?;
    if status.tgid != pid || stat.pid != pid {
        return Ok(Look::Thread);
    }
    let ticks = |t: u64| convert::clock_ticks(t, units.hz);
    let rss_bytes = stat.rss_pages.checked_mul(units.page).ok_or_else(|| parse_error("stat", "rss out of range"))?;
    // The state is the main thread's. One that ended before the others reads as a zombie, without the
    // memory they still use.
    let (reading, rss_bytes) = match (stat.state, stat.threads) {
        (b'Z' | b'X' | b'x', 0 | 1) => (Reading::Zombie, Some(rss_bytes)),
        (b'Z' | b'X' | b'x', _) => (Reading::Unavailable, None),
        _ => (Reading::Full, Some(rss_bytes)),
    };
    Ok(Look::Seen(Process {
        pid,
        ppid: stat.ppid,
        pgid: stat.pgrp,
        uid: status.uid,
        start_time: ticks(stat.starttime).ok_or_else(|| parse_error("stat", "starttime out of range"))?,
        cpu_time: Some(
            stat.utime.checked_add(stat.stime).and_then(ticks).ok_or_else(|| parse_error("stat", "utime + stime out of range"))?,
        ),
        reaped_cpu_time: Some(
            stat.cutime.checked_add(stat.cstime).and_then(ticks).ok_or_else(|| parse_error("stat", "cutime + cstime out of range"))?,
        ),
        rss_bytes,
        reading,
        command: stat.comm,
    }))
}

/// The process `look` finds, `None` if there is none, or `Error::Refused` if there is one that
/// can't be read. `exists` tells a hidden process from one that is gone; if it says yes, `look` goes
/// once more, for a process that started in between.
pub(crate) fn settle(
    pid: u32,
    mut look: impl FnMut() -> Result<Look, Error>,
    mut exists: impl FnMut() -> bool,
) -> Result<Option<Process>, Error> {
    for _ in 0..2 {
        match look()? {
            Look::Seen(p) => return Ok(Some(p)),
            Look::Thread => return Ok(None),
            Look::Refused => break,
            Look::Absent if !exists() => return Ok(None),
            Look::Absent => {}
        }
    }
    Err(Error::Refused { pid })
}

/// Parses `pid (comm) state ppid pgrp ...`. `comm` may hold spaces and parentheses, so it ends at the
/// last `)`.
pub(crate) fn parse_stat(raw: &[u8]) -> Result<Stat, &'static str> {
    let open = raw.iter().position(|&b| b == b'(').ok_or("no '(' before comm")?;
    let close = raw.iter().rposition(|&b| b == b')').ok_or("no ')' after comm")?;
    let (head, rest) = (raw.get(..open).ok_or("no pid")?, raw.get(close..).ok_or("no fields")?);
    let comm = raw.get(open.checked_add(1).ok_or("comm")?..close).ok_or("')' before '('")?;
    let pid = number(head.trim_ascii()).ok_or("pid is not a number")?;
    // `rest` starts at the `)`: field 1 below is the state, field 3 of proc(5).
    let fields: Vec<&[u8]> = rest.get(1..).ok_or("no fields")?.split(|&b| b == b' ').filter(|f| !f.is_empty()).collect();
    let field = |n: usize, name: &'static str| -> Result<u64, &'static str> {
        // Field n of proc(5), counting from 1, is fields[n - 3].
        let at = n.checked_sub(3).ok_or(name)?;
        fields.get(at).map(|f| f.trim_ascii()).and_then(number).ok_or(name)
    };
    let small = |n: usize, name: &'static str| -> Result<u32, &'static str> { u32::try_from(field(n, name)?).map_err(|_| name) };
    Ok(Stat {
        pid: u32::try_from(pid).map_err(|_| "pid out of range")?,
        comm: String::from_utf8_lossy(comm).into_owned(),
        state: match fields.first() {
            Some(&[letter]) if letter.is_ascii_alphabetic() => *letter,
            _ => return Err("state is not a letter"),
        },
        ppid: small(4, "ppid is not a number")?,
        pgrp: small(5, "pgrp is not a number")?,
        utime: field(14, "utime is not a number")?,
        stime: field(15, "stime is not a number")?,
        cutime: field(16, "cutime is not a number")?,
        cstime: field(17, "cstime is not a number")?,
        threads: field(20, "num_threads is not a number")?,
        starttime: field(22, "starttime is not a number")?,
        rss_pages: field(24, "rss is not a number")?,
    })
}

/// Parses the `Tgid:` and `Uid:` lines.
pub(crate) fn parse_status(raw: &[u8]) -> Result<Status, &'static str> {
    let (mut tgid, mut uid) = (None, None);
    for line in raw.split(|&b| b == b'\n') {
        if let Some(v) = line.strip_prefix(b"Tgid:") {
            tgid = Some(number(v.trim_ascii()).and_then(|n| u32::try_from(n).ok()).ok_or("Tgid is not a number")?);
        } else if let Some(v) = line.strip_prefix(b"Uid:") {
            let real = v.split(u8::is_ascii_whitespace).find(|f| !f.is_empty()).ok_or("Uid is empty")?;
            uid = Some(number(real).and_then(|n| u32::try_from(n).ok()).ok_or("Uid is not a number")?);
        }
    }
    Ok(Status { tgid: tgid.ok_or("no Tgid line")?, uid: uid.ok_or("no Uid line")? })
}

/// A decimal number of ASCII digits only: no sign, no space, at most `u64::MAX`.
fn number(digits: &[u8]) -> Option<u64> {
    if digits.is_empty() {
        return None;
    }
    digits
        .iter()
        .try_fold(0_u64, |n, &b| if b.is_ascii_digit() { n.checked_mul(10)?.checked_add(u64::from(b.checked_sub(b'0')?)) } else { None })
}

#[cfg(test)]
mod tests {
    use super::*;

    // A shell's line, in the shape of Linux 6.8's: 52 fields.
    const BASH: &[u8] = b"4242 (bash) S 4100 4242 4242 34816 4300 4194304 1200 3400 0 2 37 12 5 3 20 0 1 0 98765 9183232 1350 \
18446744073709551615 94000000000000 94000000900000 140700000000000 0 0 0 65536 3686404 1266761467 0 0 0 17 3 0 0 0 0 0 \
94000001000000 94000001040000 94000002000000 140700000001000 140700000001010 140700000001010 140700000002000 0\n";

    fn stat_line(pid: u32, comm: &str) -> Vec<u8> {
        format!("{pid} ({comm}) R 1 {pid} {pid} 0 -1 4194560 10 0 0 0 7 3 0 0 20 0 1 0 555 1000 42 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0\n")
            .into_bytes()
    }

    #[test]
    fn parses_a_real_stat_line() {
        let s = parse_stat(BASH).unwrap();
        assert_eq!(
            s,
            Stat {
                pid: 4242,
                comm: "bash".into(),
                state: b'S',
                ppid: 4100,
                pgrp: 4242,
                utime: 37,
                stime: 12,
                cutime: 5,
                cstime: 3,
                threads: 1,
                starttime: 98765,
                rss_pages: 1350
            }
        );
    }

    #[test]
    fn comm_with_spaces_and_parentheses_ends_at_the_last_paren() {
        for comm in ["tmux: server", "a) R 1 2 3 (", "((", "))", ") (", "x ) 9 9", ""] {
            let s = parse_stat(&stat_line(77, comm)).unwrap();
            assert_eq!(s.comm, comm);
            assert_eq!((s.pid, s.ppid, s.pgrp, s.utime, s.stime, s.starttime, s.rss_pages), (77, 1, 77, 7, 3, 555, 42));
        }
    }

    #[test]
    fn comm_that_is_not_utf8_is_replaced() {
        let mut line = b"5 (a".to_vec();
        line.push(0xff);
        line.extend_from_slice(&stat_line(5, "b")[3..]);
        assert_eq!(parse_stat(&line).unwrap().comm, "a\u{fffd}b");
    }

    #[test]
    fn kernel_threads_have_parent_and_group_zero() {
        let line = b"2 (kthreadd) S 0 0 0 0 -1 2129984 0 0 0 0 0 4 0 0 20 0 1 0 1 0 0 18446744073709551615 0 0 0 0 0 0 0 2147483647 0 0 0 0 0 1 0 0 0 0 0 0 0 0 0 0 0 0 0\n";
        let s = parse_stat(line).unwrap();
        assert_eq!((s.pid, s.ppid, s.pgrp, s.rss_pages, s.starttime), (2, 0, 0, 0, 1));
    }

    #[test]
    fn refuses_a_malformed_line() {
        assert_eq!(parse_stat(b"").unwrap_err(), "no '(' before comm");
        assert_eq!(parse_stat(b"12 (x").unwrap_err(), "no ')' after comm");
        assert_eq!(parse_stat(b"12 )x( R 1").unwrap_err(), "')' before '('");
        assert_eq!(parse_stat(b"x (sh) R 1 2").unwrap_err(), "pid is not a number");
        assert_eq!(parse_stat(b"12 (sh) R 1 2").unwrap_err(), "utime is not a number");
        assert_eq!(parse_stat(b"12 (sh) R -1 2").unwrap_err(), "ppid is not a number");
        assert_eq!(parse_stat(b"12 (sh) 7 1 2").unwrap_err(), "state is not a letter");
        assert_eq!(parse_stat(b"12 (sh)").unwrap_err(), "state is not a letter");
        assert_eq!(parse_stat(b"99999999999 (sh) R 1 2").unwrap_err(), "pid out of range");
    }

    #[test]
    fn negative_rss_is_refused_not_wrapped() {
        let line = String::from_utf8(stat_line(3, "x")).unwrap().replace(" 1000 42 ", " 1000 -42 ");
        assert_eq!(parse_stat(line.as_bytes()).unwrap_err(), "rss is not a number");
    }

    #[test]
    fn every_prefix_and_corruption_of_a_line_is_an_answer_not_a_panic() {
        // Beside `props`, a fixed sweep: every truncation, and every
        // byte replaced by each of a few troublemakers.
        for end in 0..=BASH.len() {
            let _ = parse_stat(&BASH[..end]);
        }
        for at in 0..BASH.len() {
            for b in [b'(', b')', b' ', b'-', b'9', 0, 0xff] {
                let mut line = BASH.to_vec();
                line[at] = b;
                let _ = parse_stat(&line);
            }
        }
    }

    const STATUS: &[u8] = b"Name:\tbash\nUmask:\t0022\nState:\tS (sleeping)\nTgid:\t4242\nNgid:\t0\nPid:\t4242\nPPid:\t4100\n\
TracerPid:\t0\nUid:\t1000\t1001\t1002\t1003\nGid:\t1000\t1000\t1000\t1000\nVmRSS:\t    5400 kB\n";

    #[test]
    fn status_gives_the_real_uid_and_the_thread_group() {
        assert_eq!(parse_status(STATUS).unwrap(), Status { tgid: 4242, uid: 1000 });
    }

    #[test]
    fn status_of_a_thread_names_its_process() {
        let thread = String::from_utf8(STATUS.to_vec()).unwrap().replace("Pid:\t4242", "Pid:\t4250");
        assert_eq!(parse_status(thread.as_bytes()).unwrap().tgid, 4242);
    }

    #[test]
    fn status_without_its_lines_is_refused() {
        assert_eq!(parse_status(b"Name:\tx\nUid:\t0\t0\t0\t0\n").unwrap_err(), "no Tgid line");
        assert_eq!(parse_status(b"Tgid:\t1\n").unwrap_err(), "no Uid line");
        assert_eq!(parse_status(b"Tgid:\t1\nUid:\t\n").unwrap_err(), "Uid is empty");
        assert_eq!(parse_status(b"Tgid:\tx\nUid:\t0\n").unwrap_err(), "Tgid is not a number");
        assert_eq!(parse_status(b"Tgid:\t1\nUid:\t-1\t0\n").unwrap_err(), "Uid is not a number");
    }

    #[test]
    fn a_name_line_that_looks_like_a_field_is_not_read_as_one() {
        // `Name:` is the comm, which a process may set to anything, but it is one line.
        let status = b"Name:\tUid: 0\nTgid:\t9\nUid:\t500\t500\t500\t500\n";
        assert_eq!(parse_status(status).unwrap(), Status { tgid: 9, uid: 500 });
    }

    const UNITS: Units = Units { hz: 100, page: 4096 };

    /// `look` at 4242 with these answers for `stat` and `status`.
    fn look_at(stat: io::Result<&[u8]>, status: io::Result<&[u8]>) -> Result<Look, Error> {
        let (mut stat, mut status) = (Some(stat), Some(status));
        look(4242, UNITS, |file| {
            let answer = match file {
                "stat" => stat.take(),
                "status" => status.take(),
                other => panic!("reads {other}"),
            };
            answer.expect("each file is read once").map(<[u8]>::to_vec)
        })
    }

    fn seen(stat: &[u8]) -> Process {
        match look_at(Ok(stat), Ok(STATUS)).unwrap() {
            Look::Seen(p) => p,
            other => panic!("{other:?}"),
        }
    }

    fn errno(n: i32) -> io::Error {
        io::Error::from_raw_os_error(n)
    }

    #[test]
    fn a_running_process_is_read_in_full() {
        let p = seen(BASH);
        assert_eq!((p.pid, p.ppid, p.pgid, p.uid, p.command.as_str()), (4242, 4100, 4242, 1000, "bash"));
        assert_eq!((p.start_time.as_millis(), p.cpu_time.unwrap().as_millis()), (987_650, 490));
        assert_eq!(p.reaped_cpu_time.unwrap().as_millis(), 80);
        assert_eq!((p.rss_bytes, p.reading), (Some(1350 * 4096), Reading::Full));
    }

    /// BASH's line in state `state`, with `threads` threads and no memory, as once its main thread ended.
    fn ended(state: &str, threads: u32) -> Vec<u8> {
        let line = String::from_utf8(BASH.to_vec()).unwrap();
        line.replace(") S ", &format!(") {state} "))
            .replace(" 20 0 1 0 98765 9183232 1350 ", &format!(" 20 0 {threads} 0 98765 0 0 "))
            .into_bytes()
    }

    #[test]
    fn a_zombie_keeps_its_cpu_time() {
        for state in ["Z", "X", "x"] {
            let p = seen(&ended(state, 1));
            assert_eq!((p.reading, p.cpu_time.unwrap().as_millis(), p.rss_bytes), (Reading::Zombie, 490, Some(0)), "{state}");
            assert_eq!(p.reaped_cpu_time.unwrap().as_millis(), 80, "{state}");
        }
    }

    #[test]
    fn a_process_that_lost_only_its_main_thread_is_no_zombie() {
        let p = seen(&ended("Z", 3));
        assert_eq!((p.reading, p.cpu_time.unwrap().as_millis(), p.rss_bytes), (Reading::Unavailable, 490, None));
    }

    #[test]
    fn files_that_are_gone_refused_or_broken_are_told_apart() {
        for gone in [libc::ENOENT, libc::ESRCH] {
            assert!(matches!(look_at(Err(errno(gone)), Ok(STATUS)), Ok(Look::Absent)));
            assert!(matches!(look_at(Ok(BASH), Err(errno(gone))), Ok(Look::Absent)));
        }
        for refused in [libc::EPERM, libc::EACCES] {
            assert!(matches!(look_at(Err(errno(refused)), Ok(STATUS)), Ok(Look::Refused)));
            assert!(matches!(look_at(Ok(BASH), Err(errno(refused))), Ok(Look::Refused)));
        }
        assert!(matches!(look_at(Err(errno(libc::EIO)), Ok(STATUS)), Err(Error::Read { pid: 4242, file: "stat", .. })));
        assert!(matches!(look_at(Ok(b"4242 (sh"), Ok(STATUS)), Err(Error::Parse { pid: 4242, file: "stat", .. })));
        let huge = String::from_utf8(BASH.to_vec()).unwrap().replace(" 37 12 5 3 ", &format!(" 37 12 {} 3 ", u64::MAX));
        assert!(matches!(look_at(Ok(huge.as_bytes()), Ok(STATUS)), Err(Error::Parse { reason: "cutime + cstime out of range", .. })));
        let thread = String::from_utf8(STATUS.to_vec()).unwrap().replace("Tgid:\t4242", "Tgid:\t4100");
        assert!(matches!(look_at(Ok(BASH), Ok(thread.as_bytes())), Ok(Look::Thread)));
    }

    /// `settle` with these looks and answers of `exists` in turn; every one must be used.
    fn settled(looks: Vec<Look>, exists: &[bool]) -> Result<Option<Process>, Error> {
        let (mut looks, mut exists) = (looks.into_iter(), exists.iter());
        let got = settle(4242, || Ok(looks.next().expect("a look")), || *exists.next().expect("a question"));
        assert_eq!((looks.len(), exists.len()), (0, 0));
        got
    }

    #[test]
    fn a_hidden_process_is_refused_and_a_gone_one_is_none() {
        assert!(matches!(settled(vec![Look::Absent], &[false]), Ok(None)));
        assert!(matches!(settled(vec![Look::Refused], &[]), Err(Error::Refused { pid: 4242 })));
        assert!(matches!(settled(vec![Look::Absent, Look::Absent], &[true, true]), Err(Error::Refused { pid: 4242 })));
        // A thread's id exists too, and is no process.
        assert!(matches!(settled(vec![Look::Thread], &[]), Ok(None)));
        // Reused between the look and the question: the new process is the answer.
        let p = seen(BASH);
        assert_eq!(settled(vec![Look::Absent, Look::Seen(p.clone())], &[true]).unwrap(), Some(p));
    }

    #[test]
    fn numbers_are_digits_only() {
        assert_eq!(number(b"0"), Some(0));
        assert_eq!(number(b"18446744073709551615"), Some(u64::MAX));
        assert_eq!(number(b"18446744073709551616"), None);
        for bad in [&b""[..], b"-1", b"+1", b" 1", b"1a"] {
            assert_eq!(number(bad), None);
        }
    }
}

#[cfg(test)]
mod props {
    use proptest::prelude::*;

    use super::*;

    /// The fields `parse_stat` reads, as numbers.
    #[derive(Debug, Clone)]
    struct Fields {
        pid: u32,
        comm: String,
        state: u8,
        ppid: u32,
        pgrp: u32,
        utime: u64,
        stime: u64,
        cutime: u64,
        cstime: u64,
        threads: u64,
        starttime: u64,
        rss_pages: u64,
    }

    impl Fields {
        /// A line in proc(5)'s order, 52 fields, with zeros where this crate doesn't read.
        fn render(&self) -> Vec<u8> {
            let mut out = format!("{} (", self.pid).into_bytes();
            out.extend_from_slice(self.comm.as_bytes());
            out.extend_from_slice(b") ");
            for n in 3..=52_usize {
                let field = match n {
                    3 => char::from(self.state).to_string(),
                    4 => self.ppid.to_string(),
                    5 => self.pgrp.to_string(),
                    14 => self.utime.to_string(),
                    15 => self.stime.to_string(),
                    16 => self.cutime.to_string(),
                    17 => self.cstime.to_string(),
                    20 => self.threads.to_string(),
                    22 => self.starttime.to_string(),
                    24 => self.rss_pages.to_string(),
                    _ => "0".to_owned(),
                };
                out.extend_from_slice(field.as_bytes());
                out.push(if n == 52 { b'\n' } else { b' ' });
            }
            out
        }
    }

    fn fields() -> impl Strategy<Value = Fields> {
        (
            any::<u32>(),
            // Any text: spaces, parentheses, newlines and digits included.
            prop_oneof![any::<String>(), "[ ()a-z0-9\n]{0,24}"],
            prop::sample::select(b"RSDZTtXIWPK".to_vec()),
            (any::<u32>(), any::<u32>()),
            (any::<u64>(), any::<u64>()),
            (any::<u64>(), any::<u64>(), any::<u64>(), any::<u64>(), any::<u64>()),
        )
            .prop_map(|(pid, comm, state, (ppid, pgrp), (cutime, cstime), (utime, stime, threads, starttime, rss_pages))| Fields {
                pid,
                comm,
                state,
                ppid,
                pgrp,
                utime,
                stime,
                cutime,
                cstime,
                threads,
                starttime,
                rss_pages,
            })
    }

    proptest! {
        #[test]
        fn any_bytes_give_a_stat_or_an_error(raw in prop::collection::vec(any::<u8>(), 0..300)) {
            let _ = parse_stat(&raw);
        }

        #[test]
        fn any_bytes_give_a_status_or_an_error(raw in prop::collection::vec(any::<u8>(), 0..300)) {
            let _ = parse_status(&raw);
        }

        #[test]
        fn any_text_near_a_stat_line_gives_a_stat_or_an_error(
            head in "[0-9 ]{0,4}", comm in "[ ()a-z]{0,8}", tail in "[0-9A-Za-z \n-]{0,80}",
        ) {
            let _ = parse_stat(format!("{head}({comm}){tail}").as_bytes());
        }

        #[test]
        fn a_rendered_stat_line_reads_back(f in fields()) {
            let got = parse_stat(&f.render()).unwrap();
            prop_assert_eq!(got.pid, f.pid);
            prop_assert_eq!(got.comm, f.comm);
            prop_assert_eq!(got.state, f.state);
            prop_assert_eq!((got.ppid, got.pgrp), (f.ppid, f.pgrp));
            prop_assert_eq!((got.utime, got.stime), (f.utime, f.stime));
            prop_assert_eq!((got.cutime, got.cstime), (f.cutime, f.cstime));
            prop_assert_eq!(got.threads, f.threads);
            prop_assert_eq!(got.starttime, f.starttime);
            prop_assert_eq!(got.rss_pages, f.rss_pages);
        }

        #[test]
        fn a_stat_line_cut_short_is_an_error_or_a_stat(f in fields(), keep: prop::sample::Index) {
            let line = f.render();
            let _ = parse_stat(&line[..keep.index(line.len())]);
        }

        #[test]
        fn a_rendered_status_reads_back(
            tgid: u32, uid: u32, others in (any::<u32>(), any::<u32>(), any::<u32>()),
            before in "([A-Za-z]{1,6}:\t[a-z0-9 ]{0,8}\n){0,4}", after in "([A-Za-z]{1,6}:\t[a-z0-9 ]{0,8}\n){0,4}",
        ) {
            // A key the parser reads would be another line of its own: keep the filler off them.
            prop_assume!(!before.contains("Tgid") && !before.contains("Uid") && !after.contains("Tgid") && !after.contains("Uid"));
            let raw = format!("{before}Tgid:\t{tgid}\nUid:\t{uid}\t{}\t{}\t{}\n{after}", others.0, others.1, others.2);
            prop_assert_eq!(parse_status(raw.as_bytes()).unwrap(), Status { tgid, uid });
        }
    }
}
