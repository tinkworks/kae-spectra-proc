//! Parsers of Linux's `/proc/<pid>/stat` and `/proc/<pid>/status` (proc(5)). Pure, so tested on every
//! platform.
#![deny(clippy::arithmetic_side_effects)]

/// The fields of `/proc/<pid>/stat` this crate reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stat {
    pub(crate) pid: u32,
    pub(crate) comm: String,
    pub(crate) ppid: u32,
    pub(crate) pgrp: u32,
    /// Clock ticks in user mode.
    pub(crate) utime: u64,
    /// Clock ticks in kernel mode.
    pub(crate) stime: u64,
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
        ppid: small(4, "ppid is not a number")?,
        pgrp: small(5, "pgrp is not a number")?,
        utime: field(14, "utime is not a number")?,
        stime: field(15, "stime is not a number")?,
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
            Stat { pid: 4242, comm: "bash".into(), ppid: 4100, pgrp: 4242, utime: 37, stime: 12, starttime: 98765, rss_pages: 1350 }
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
        assert_eq!(parse_stat(b"99999999999 (sh) R 1 2").unwrap_err(), "pid out of range");
    }

    #[test]
    fn negative_rss_is_refused_not_wrapped() {
        let line = String::from_utf8(stat_line(3, "x")).unwrap().replace(" 1000 42 ", " 1000 -42 ");
        assert_eq!(parse_stat(line.as_bytes()).unwrap_err(), "rss is not a number");
    }

    #[test]
    fn every_prefix_and_corruption_of_a_line_is_an_answer_not_a_panic() {
        // In place of a property test (no proptest in the template): every truncation, and every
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
