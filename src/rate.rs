//! CPU use between two snapshots: pure, on whatever slices the caller has.

use std::collections::HashMap;
use std::time::Duration;

use crate::Process;

/// The CPU rate of each process of `after`, in its order: the CPU time it spent since `before`, over
/// `elapsed`, the wall time between the two snapshots. 1.0 is one CPU kept busy, so a process with
/// several threads can pass it. Take `elapsed` from a monotonic clock ([`std::time::Instant`]), read at
/// the same point of both snapshots.
///
/// Processes are matched by `(pid, start_time)`, so a reused pid never pairs two of them. The rate is
/// `None`, never 0, where there is none to give: the process isn't in `before`, its `cpu_time` is `None`
/// in either snapshot ([`Process::reading`] says why), its `cpu_time` went down, or `elapsed` is zero.
/// A process that is only in `before` has no entry.
///
/// ```
/// # fn main() -> Result<(), kae_spectra_proc::Error> {
/// use std::time::Instant;
///
/// let (t0, before) = (Instant::now(), kae_spectra_proc::snapshot()?);
/// // ... later ...
/// let (t1, after) = (Instant::now(), kae_spectra_proc::snapshot()?);
/// for (process, rate) in kae_spectra_proc::cpu_rates(&before, &after, t1 - t0) {
///     if let Some(rate) = rate {
///         println!("{} {:.1}%", process.pid, rate * 100.0);
///     }
/// }
/// # Ok(())
/// # }
/// ```
pub fn cpu_rates<'a>(before: &[Process], after: &'a [Process], elapsed: Duration) -> Vec<(&'a Process, Option<f64>)> {
    let earlier: HashMap<(u32, Duration), Option<Duration>> = before.iter().map(|p| ((p.pid, p.start_time), p.cpu_time)).collect();
    let rate = |p: &Process| {
        let was = earlier.get(&(p.pid, p.start_time)).copied().flatten()?;
        let spent = p.cpu_time?.checked_sub(was)?;
        (!elapsed.is_zero()).then(|| spent.div_duration_f64(elapsed))
    };
    after.iter().map(|p| (p, rate(p))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Reading;

    const SEC: Duration = Duration::from_secs(1);

    fn p(pid: u32, start_secs: u64, cpu_ms: Option<u64>) -> Process {
        Process {
            pid,
            ppid: 1,
            pgid: pid,
            uid: 501,
            start_time: Duration::from_secs(start_secs),
            cpu_time: cpu_ms.map(Duration::from_millis),
            reaped_cpu_time: None,
            rss_bytes: None,
            reading: Reading::Unavailable,
            command: format!("p{pid}"),
        }
    }

    fn rates(before: &[Process], after: &[Process], elapsed: Duration) -> Vec<(u32, Option<f64>)> {
        cpu_rates(before, after, elapsed).into_iter().map(|(p, rate)| (p.pid, rate)).collect()
    }

    #[test]
    fn a_rate_is_cpu_time_over_wall_time() {
        let before = [p(1, 0, Some(1000)), p(2, 5, Some(0)), p(3, 6, Some(70))];
        let after = [p(1, 0, Some(2000)), p(2, 5, Some(6000)), p(3, 6, Some(70))];
        // Half a CPU, three CPUs, and an idle process: a 0 that was measured.
        assert_eq!(rates(&before, &after, 2 * SEC), [(1, Some(0.5)), (2, Some(3.0)), (3, Some(0.0))]);
    }

    #[test]
    fn a_reused_pid_never_pairs_two_processes() {
        let before = [p(7, 10, Some(1000))];
        let after = [p(7, 11, Some(1500))];
        assert_eq!(rates(&before, &after, SEC), [(7, None)]);
        // Both in one table, read while the pid changed hands: each pairs with itself.
        let both = [p(7, 10, Some(1250)), p(7, 11, Some(1500))];
        assert_eq!(rates(&before, &both, SEC), [(7, Some(0.25)), (7, None)]);
        assert_eq!(rates(&both, &after, SEC), [(7, Some(0.0))]);
    }

    #[test]
    fn no_cpu_time_in_either_snapshot_is_no_rate() {
        let (known, unknown) = ([p(7, 10, Some(1000))], [p(7, 10, None)]);
        assert_eq!(rates(&unknown, &known, SEC), [(7, None)]);
        assert_eq!(rates(&known, &unknown, SEC), [(7, None)]);
        assert_eq!(rates(&unknown, &unknown, SEC), [(7, None)]);
    }

    #[test]
    fn a_process_in_one_snapshot_only_has_no_rate() {
        let (old, new) = ([p(7, 10, Some(1000))], [p(8, 20, Some(10))]);
        assert_eq!(rates(&old, &new, SEC), [(8, None)]);
        assert_eq!(rates(&old, &[], SEC), []);
    }

    #[test]
    fn no_time_between_or_cpu_time_going_down_is_no_rate() {
        let (less, more) = ([p(7, 10, Some(1000))], [p(7, 10, Some(2000))]);
        assert_eq!(rates(&less, &more, Duration::ZERO), [(7, None)]);
        assert_eq!(rates(&more, &less, SEC), [(7, None)]);
    }
}
