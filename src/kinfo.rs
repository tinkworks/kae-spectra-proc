//! A reader of macOS's `struct kinfo_proc` records (`sysctl kern.proc`), as bytes. Pure, so tested on
//! every platform.
//!
//! The offsets are those of `<sys/sysctl.h>`, measured with `offsetof` on 2026-12-21 on macOS 26.6.2
//! (Apple M3 Max), the same for `arm64` and `x86_64`: a stable ABI, the one `ps` reads.
#![deny(clippy::arithmetic_side_effects)]

/// `sizeof(struct kinfo_proc)`.
pub(crate) const SIZE: usize = 648;
const START_SEC: usize = 0; // kp_proc.p_starttime.tv_sec, i64
const START_USEC: usize = 8; // kp_proc.p_starttime.tv_usec, i32
const STAT: usize = 36; // kp_proc.p_stat, u8
const PID: usize = 40; // kp_proc.p_pid, i32
const COMM: usize = 243; // kp_proc.p_comm, 17 bytes
const COMM_LEN: usize = 17;
const RUID: usize = 392; // kp_eproc.e_pcred.p_ruid, u32
const PPID: usize = 560; // kp_eproc.e_ppid, i32
const PGID: usize = 564; // kp_eproc.e_pgid, i32
/// `SZOMB`, a `p_stat`.
const ZOMBIE: u8 = 5;

/// What one record says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) pid: u32,
    pub(crate) ppid: u32,
    pub(crate) pgid: u32,
    pub(crate) uid: u32,
    pub(crate) start_sec: u64,
    pub(crate) start_usec: u32,
    /// `p_comm`, up to its NUL: at most 16 bytes.
    pub(crate) comm: String,
    pub(crate) zombie: bool,
}

/// The records of `buf`, in its order, pid 0 (the kernel's task) left out.
pub(crate) fn parse(buf: &[u8]) -> Result<Vec<Row>, &'static str> {
    let (records, rest) = buf.as_chunks::<SIZE>();
    if !rest.is_empty() {
        return Err("kern.proc gave a partial kinfo_proc record");
    }
    let mut rows = Vec::new();
    for rec in records {
        let row = row(rec).ok_or("a kinfo_proc record with a negative id or time")?;
        if row.pid != 0 {
            rows.push(row);
        }
    }
    Ok(rows)
}

fn row(rec: &[u8]) -> Option<Row> {
    let comm = rec.get(COMM..COMM.checked_add(COMM_LEN)?)?;
    let comm: Vec<u8> = comm.iter().copied().take_while(|&b| b != 0).collect();
    Some(Row {
        pid: u32::try_from(i32_at(rec, PID)?).ok()?,
        ppid: u32::try_from(i32_at(rec, PPID)?).ok()?,
        pgid: u32::try_from(i32_at(rec, PGID)?).ok()?,
        uid: u32::from_ne_bytes(bytes(rec, RUID)?),
        start_sec: u64::try_from(i64::from_ne_bytes(bytes(rec, START_SEC)?)).ok()?,
        start_usec: u32::try_from(i32_at(rec, START_USEC)?).ok()?,
        comm: String::from_utf8_lossy(&comm).into_owned(),
        zombie: *rec.get(STAT)? == ZOMBIE,
    })
}

fn i32_at(rec: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_ne_bytes(bytes(rec, at)?))
}

fn bytes<const N: usize>(rec: &[u8], at: usize) -> Option<[u8; N]> {
    rec.get(at..at.checked_add(N)?)?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: i32, parent: i32, grp: i32, user: u32, start: (i64, i32), name: &[u8], state: u8) -> Vec<u8> {
        let mut r = vec![0xa5_u8; SIZE];
        r[START_SEC..START_SEC + 8].copy_from_slice(&start.0.to_ne_bytes());
        r[START_USEC..START_USEC + 4].copy_from_slice(&start.1.to_ne_bytes());
        r[STAT] = state;
        r[PID..PID + 4].copy_from_slice(&id.to_ne_bytes());
        r[COMM..COMM + COMM_LEN].fill(0);
        r[COMM..][..name.len()].copy_from_slice(name);
        r[RUID..RUID + 4].copy_from_slice(&user.to_ne_bytes());
        r[PPID..PPID + 4].copy_from_slice(&parent.to_ne_bytes());
        r[PGID..PGID + 4].copy_from_slice(&grp.to_ne_bytes());
        r
    }

    #[test]
    fn reads_each_field_at_its_offset() {
        let buf = [record(812, 1, 812, 501, (1_766_200_000, 123_456), b"Finder", 2), record(9, 812, 812, 0, (5, 0), b"z", ZOMBIE)].concat();
        let rows = parse(&buf).unwrap();
        assert_eq!(
            rows[0],
            Row {
                pid: 812,
                ppid: 1,
                pgid: 812,
                uid: 501,
                start_sec: 1_766_200_000,
                start_usec: 123_456,
                comm: "Finder".into(),
                zombie: false
            }
        );
        assert_eq!((rows[1].pid, rows[1].uid, rows[1].zombie), (9, 0, true));
    }

    #[test]
    fn the_kernel_task_is_left_out() {
        let buf = [record(0, 0, 0, 0, (1, 0), b"kernel_task", 2), record(1, 0, 1, 0, (2, 0), b"launchd", 2)].concat();
        let rows = parse(&buf).unwrap();
        assert_eq!(rows.iter().map(|r| r.pid).collect::<Vec<_>>(), [1]);
        assert_eq!(rows[0].ppid, 0);
    }

    #[test]
    fn comm_of_sixteen_bytes_and_no_nul_stops_at_the_field() {
        let rows = parse(&record(3, 1, 3, 0, (1, 0), b"exactly16bytes!!", 2)).unwrap();
        assert_eq!(rows[0].comm, "exactly16bytes!!");
        let mut full = record(3, 1, 3, 0, (1, 0), b"", 2);
        full[COMM..COMM + COMM_LEN].fill(b'x');
        assert_eq!(parse(&full).unwrap()[0].comm, "x".repeat(COMM_LEN));
    }

    #[test]
    fn an_empty_buffer_is_no_process() {
        assert_eq!(parse(&[]).unwrap(), []);
    }

    #[test]
    fn a_partial_record_is_refused() {
        let buf = record(3, 1, 3, 0, (1, 0), b"sh", 2);
        assert!(parse(&buf[..SIZE - 1]).is_err());
        assert!(parse(&[buf.clone(), buf[..10].to_vec()].concat()).is_err());
    }

    #[test]
    fn negative_ids_and_times_are_refused() {
        assert!(parse(&record(-1, 1, 1, 0, (1, 0), b"x", 2)).is_err());
        assert!(parse(&record(5, -1, 1, 0, (1, 0), b"x", 2)).is_err());
        assert!(parse(&record(5, 1, -1, 0, (1, 0), b"x", 2)).is_err());
        assert!(parse(&record(5, 1, 1, 0, (-1, 0), b"x", 2)).is_err());
        assert!(parse(&record(5, 1, 1, 0, (1, -1), b"x", 2)).is_err());
    }

    #[test]
    fn any_bytes_of_record_size_are_an_answer_not_a_panic() {
        // In place of a property test: every length up to three records, of a few fill bytes.
        for fill in [0_u8, 0x7f, 0xff] {
            for len in 0..=3 * SIZE {
                let _ = parse(&vec![fill; len]);
            }
        }
    }
}
