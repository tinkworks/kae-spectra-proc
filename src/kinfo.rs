//! A reader of macOS's `struct kinfo_proc` records (`sysctl kern.proc`), as bytes. Pure, so tested on
//! every platform.
//!
//! The offsets are those of `<sys/sysctl.h>`, measured with `offsetof` on 2026-12-21 on macOS 26.6.2
//! (Apple M3 Max), the same for `arm64` and `x86_64`: a stable ABI, the one `ps` reads.
#![deny(clippy::arithmetic_side_effects)]

use crate::Reading;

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

/// The one record of `buf`, the answer for `pid` (`kern.proc.pid`), or `None` if there is none.
pub(crate) fn one(buf: &[u8], pid: u32) -> Result<Option<Row>, &'static str> {
    let mut rows = parse(buf)?.into_iter();
    match (rows.next(), rows.next()) {
        (None, _) => Ok(None),
        (Some(row), None) if row.pid == pid => Ok(Some(row)),
        _ => Err("kern.proc.pid gave another process than the one asked for"),
    }
}

/// Why `proc_pidinfo` gave no task info.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoTask {
    /// Not for this caller.
    Refused,
    /// No live process has the pid: it is a zombie or gone.
    NotLive,
    /// Anything else, such as fewer bytes than asked for.
    Other,
}

impl NoTask {
    pub(crate) fn from_errno(errno: Option<i32>) -> Self {
        match errno {
            Some(libc::EPERM | libc::EACCES) => Self::Refused,
            Some(libc::ESRCH) => Self::NotLive,
            _ => Self::Other,
        }
    }
}

/// What a record and the task info say together.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Settled<T> {
    /// The task info, which has every field of the process that has the pid now.
    Read(T),
    /// The record only, and why.
    RecordOnly(Row, Reading),
    /// The process exited and was reaped.
    Gone,
}

/// Asks for the task info of the process `row` names. A process can exit, and its pid be reused,
/// between the two reads: when no live process has the pid, `again` reads the record once more.
pub(crate) fn settle<T, E>(
    mut row: Row,
    mut task: impl FnMut(u32) -> Result<T, NoTask>,
    mut again: impl FnMut(u32) -> Result<Option<Row>, E>,
) -> Result<Settled<T>, E> {
    // More than one round only when the pid was reused in between.
    for _ in 0..3 {
        if row.zombie {
            return Ok(Settled::RecordOnly(row, Reading::Zombie));
        }
        match task(row.pid) {
            Ok(task) => return Ok(Settled::Read(task)),
            Err(NoTask::Refused) => return Ok(Settled::RecordOnly(row, Reading::Refused)),
            Err(NoTask::Other) => return Ok(Settled::RecordOnly(row, Reading::Unavailable)),
            Err(NoTask::NotLive) => {}
        }
        let Some(now) = again(row.pid)? else { return Ok(Settled::Gone) };
        if (now.start_sec, now.start_usec) == (row.start_sec, row.start_usec) {
            // The same process, not live any more: a zombie, or on the way there.
            return Ok(Settled::RecordOnly(now, Reading::Zombie));
        }
        row = now;
    }
    Ok(Settled::Gone)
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
    fn one_record_is_the_process_asked_for_or_an_error() {
        let buf = record(7, 1, 7, 501, (9, 1), b"sh", 2);
        assert_eq!(one(&buf, 7).unwrap().map(|r| r.pid), Some(7));
        assert_eq!(one(&[], 7).unwrap(), None);
        assert!(one(&buf, 8).is_err(), "another pid");
        assert!(one(&[buf.clone(), buf.clone()].concat(), 7).is_err(), "two records");
        assert!(one(&buf[..SIZE - 8], 7).is_err(), "a kernel that wrote less than a record");
    }

    fn alive(pid: i32, start: i64) -> Row {
        parse(&record(pid, 1, pid, 501, (start, 0), b"sh", 2)).unwrap().remove(0)
    }

    fn dead(pid: i32, start: i64) -> Row {
        Row { zombie: true, ..alive(pid, start) }
    }

    /// `settle` with the answers of each call in turn; an unexpected call panics.
    fn settled(row: Row, tasks: &[Result<u8, NoTask>], records: &[Option<Row>]) -> Settled<u8> {
        let (mut tasks, mut records) = (tasks.iter(), records.iter());
        let got = settle(row, |_| *tasks.next().expect("a task read"), |_| Ok::<_, ()>(records.next().expect("a record read").clone()));
        assert_eq!((tasks.len(), records.len()), (0, 0), "every answer was asked for");
        got.unwrap()
    }

    #[test]
    fn each_way_to_have_no_task_info_has_its_own_answer() {
        let row = alive(7, 100);
        let only = Settled::RecordOnly;
        assert_eq!(settled(row.clone(), &[Ok(1)], &[]), Settled::Read(1));
        assert_eq!(settled(dead(7, 100), &[], &[]), only(dead(7, 100), Reading::Zombie));
        assert_eq!(settled(row.clone(), &[Err(NoTask::Refused)], &[]), only(row.clone(), Reading::Refused));
        assert_eq!(settled(row.clone(), &[Err(NoTask::Other)], &[]), only(row, Reading::Unavailable));
    }

    #[test]
    fn a_process_that_exits_between_the_reads_is_gone_or_a_zombie() {
        let not_live = [Err(NoTask::NotLive)];
        assert_eq!(settled(alive(7, 100), &not_live, &[None]), Settled::Gone);
        assert_eq!(settled(alive(7, 100), &not_live, &[Some(dead(7, 100))]), Settled::RecordOnly(dead(7, 100), Reading::Zombie));
        // Exiting, and not marked a zombie yet.
        assert_eq!(settled(alive(7, 100), &not_live, &[Some(alive(7, 100))]), Settled::RecordOnly(alive(7, 100), Reading::Zombie));
    }

    #[test]
    fn a_pid_reused_between_the_reads_is_read_as_its_new_process() {
        let not_live = Err(NoTask::NotLive);
        assert_eq!(settled(alive(7, 100), &[not_live, Ok(2)], &[Some(alive(7, 200))]), Settled::Read(2));
        let same_second = Row { start_usec: 1, ..alive(7, 100) };
        assert_eq!(settled(alive(7, 100), &[not_live, Ok(2)], &[Some(same_second)]), Settled::Read(2));
        assert_eq!(
            settled(alive(7, 100), &[not_live, Err(NoTask::Refused)], &[Some(alive(7, 200))]),
            Settled::RecordOnly(alive(7, 200), Reading::Refused)
        );
        // Reused again and again: it stops.
        let records = [Some(alive(7, 200)), Some(alive(7, 300)), Some(alive(7, 400))];
        assert_eq!(settled(alive(7, 100), &[not_live; 3], &records), Settled::Gone);
    }

    #[test]
    fn a_failed_second_read_is_an_error() {
        assert_eq!(settle(alive(7, 100), |_| Err::<u8, _>(NoTask::NotLive), |_| Err("sysctl")), Err("sysctl"));
    }

    #[test]
    fn an_errno_names_the_reason() {
        assert_eq!(NoTask::from_errno(Some(libc::EPERM)), NoTask::Refused);
        assert_eq!(NoTask::from_errno(Some(libc::ESRCH)), NoTask::NotLive);
        assert_eq!(NoTask::from_errno(Some(libc::ENOMEM)), NoTask::Other);
        assert_eq!(NoTask::from_errno(None), NoTask::Other);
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

#[cfg(test)]
mod props {
    use proptest::prelude::*;

    use super::*;

    /// A record with each field at its offset over arbitrary filler.
    #[derive(Debug, Clone)]
    struct Fields {
        filler: Vec<u8>,
        pid: i32,
        ppid: i32,
        pgid: i32,
        uid: u32,
        start: (i64, i32),
        comm: Vec<u8>,
        state: u8,
    }

    impl Fields {
        fn render(&self) -> Vec<u8> {
            let mut r = self.filler.clone();
            r[START_SEC..][..8].copy_from_slice(&self.start.0.to_ne_bytes());
            r[START_USEC..][..4].copy_from_slice(&self.start.1.to_ne_bytes());
            r[STAT] = self.state;
            r[PID..][..4].copy_from_slice(&self.pid.to_ne_bytes());
            r[COMM..][..COMM_LEN].fill(0);
            r[COMM..][..self.comm.len()].copy_from_slice(&self.comm);
            r[RUID..][..4].copy_from_slice(&self.uid.to_ne_bytes());
            r[PPID..][..4].copy_from_slice(&self.ppid.to_ne_bytes());
            r[PGID..][..4].copy_from_slice(&self.pgid.to_ne_bytes());
            r
        }
    }

    /// Valid ids and times: what a live kernel gives.
    fn valid() -> impl Strategy<Value = Fields> {
        (
            prop::collection::vec(any::<u8>(), SIZE),
            (0..=i32::MAX, 0..=i32::MAX, 0..=i32::MAX),
            any::<u32>(),
            (0..=i64::MAX, 0..=i32::MAX),
            // `p_comm` up to its NUL: no NUL byte inside, at most 16 bytes.
            prop::collection::vec(1_u8..=255, 0..COMM_LEN),
            any::<u8>(),
        )
            .prop_map(|(filler, (pid, ppid, pgid), uid, start, comm, state)| Fields {
                filler,
                pid,
                ppid,
                pgid,
                uid,
                start,
                comm,
                state,
            })
    }

    proptest! {
        #[test]
        fn any_bytes_give_rows_or_an_error(buf in prop::collection::vec(any::<u8>(), 0..SIZE * 2 + 8), pid: u32) {
            let _ = parse(&buf);
            let _ = one(&buf, pid);
        }

        #[test]
        fn any_whole_records_give_rows_or_an_error(buf in prop::collection::vec(any::<u8>(), SIZE * 2), pid: u32) {
            let _ = parse(&buf);
            let _ = one(&buf[..SIZE], pid);
        }

        #[test]
        fn a_partial_record_is_an_error(buf in prop::collection::vec(any::<u8>(), 1..SIZE * 3)) {
            prop_assume!(buf.len() % SIZE != 0);
            prop_assert!(parse(&buf).is_err());
        }

        #[test]
        fn a_rendered_record_reads_back(f in valid()) {
            let rows = parse(&f.render()).unwrap();
            if f.pid == 0 {
                prop_assert!(rows.is_empty());
            } else {
                prop_assert_eq!(rows.len(), 1);
                let row = &rows[0];
                prop_assert_eq!(i64::from(row.pid), i64::from(f.pid));
                prop_assert_eq!(i64::from(row.ppid), i64::from(f.ppid));
                prop_assert_eq!(i64::from(row.pgid), i64::from(f.pgid));
                prop_assert_eq!(row.uid, f.uid);
                prop_assert_eq!(i64::try_from(row.start_sec).unwrap(), f.start.0);
                prop_assert_eq!(i64::from(row.start_usec), i64::from(f.start.1));
                prop_assert_eq!(&row.comm, &String::from_utf8_lossy(&f.comm).into_owned());
                prop_assert_eq!(row.zombie, f.state == ZOMBIE);
            }
        }

        #[test]
        fn a_negative_id_or_time_is_an_error(f in valid(), which in 0_usize..5, bad in i32::MIN..0) {
            let mut r = f.render();
            match which {
                0 => r[PID..][..4].copy_from_slice(&bad.to_ne_bytes()),
                1 => r[PPID..][..4].copy_from_slice(&bad.to_ne_bytes()),
                2 => r[PGID..][..4].copy_from_slice(&bad.to_ne_bytes()),
                3 => r[START_USEC..][..4].copy_from_slice(&bad.to_ne_bytes()),
                _ => r[START_SEC..][..8].copy_from_slice(&i64::from(bad).to_ne_bytes()),
            }
            prop_assert!(parse(&r).is_err());
        }

        #[test]
        fn one_answers_for_the_pid_asked(f in valid(), asked: u32) {
            prop_assume!(f.pid != 0);
            let got = one(&f.render(), asked);
            if u32::try_from(f.pid).unwrap() == asked {
                prop_assert_eq!(got.unwrap().map(|r| r.pid), Some(asked));
            } else {
                prop_assert!(got.is_err());
            }
        }
    }
}
