//! Trees and groups over a table: pure, on whatever slice the caller has.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::Process;

/// The processes whose parent is `pid`, in table order.
pub fn children(table: &[Process], pid: u32) -> Vec<&Process> {
    table.iter().filter(|p| p.ppid == pid && p.pid != pid).collect()
}

/// The processes above `pid`: its parent, the parent's parent and so on, nearest first, `pid` itself not
/// included. It ends at a process whose parent is not in the table (one without a parent, or one left
/// out of the snapshot), and at a loop, so each process appears once. Empty if `pid` is not in the table.
pub fn ancestors(table: &[Process], pid: u32) -> Vec<&Process> {
    let by_pid: HashMap<u32, &Process> = table.iter().map(|p| (p.pid, p)).collect();
    let mut seen = HashSet::from([pid]);
    let mut out = Vec::new();
    let mut at = by_pid.get(&pid);
    while let Some(parent) = at.and_then(|p| by_pid.get(&p.ppid)) {
        if !seen.insert(parent.pid) {
            break;
        }
        out.push(*parent);
        at = Some(parent);
    }
    out
}

/// Every process below `pid`: its children, theirs and so on, nearest first, `pid` itself not
/// included. Each process appears once, even if the table, read at no single instant, holds a loop.
pub fn descendants(table: &[Process], pid: u32) -> Vec<&Process> {
    let mut by_parent: HashMap<u32, Vec<&Process>> = HashMap::new();
    for p in table {
        by_parent.entry(p.ppid).or_default().push(p);
    }
    let mut seen = HashSet::from([pid]);
    let mut queue = VecDeque::from([pid]);
    let mut out = Vec::new();
    while let Some(parent) = queue.pop_front() {
        for &child in by_parent.get(&parent).map_or(&[][..], Vec::as_slice) {
            if seen.insert(child.pid) {
                out.push(child);
                queue.push_back(child.pid);
            }
        }
    }
    out
}

/// The processes of process group `pgid`, in table order.
pub fn group(table: &[Process], pgid: u32) -> Vec<&Process> {
    table.iter().filter(|p| p.pgid == pgid).collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn p(id: u32, parent: u32, grp: u32) -> Process {
        Process {
            pid: id,
            ppid: parent,
            pgid: grp,
            uid: 501,
            start_time: Duration::from_secs(u64::from(id)),
            cpu_time: None,
            reaped_cpu_time: None,
            rss_bytes: None,
            reading: crate::Reading::Unavailable,
            command: format!("p{id}"),
        }
    }

    const NONE: [u32; 0] = [];

    fn pids(ps: &[&Process]) -> Vec<u32> {
        ps.iter().map(|p| p.pid).collect()
    }

    // 1 ─┬─ 10 ─┬─ 11 ── 13
    //    │      └─ 12
    //    └─ 20 ── 21
    fn table() -> Vec<Process> {
        vec![p(1, 0, 1), p(10, 1, 10), p(11, 10, 10), p(12, 10, 10), p(13, 11, 13), p(20, 1, 20), p(21, 20, 20)]
    }

    #[test]
    fn children_are_one_level() {
        assert_eq!(pids(&children(&table(), 10)), [11, 12]);
        assert_eq!(pids(&children(&table(), 1)), [10, 20]);
        assert_eq!(pids(&children(&table(), 13)), NONE);
    }

    #[test]
    fn descendants_go_down_every_level_nearest_first() {
        assert_eq!(pids(&descendants(&table(), 10)), [11, 12, 13]);
        assert_eq!(pids(&descendants(&table(), 1)), [10, 20, 11, 12, 21, 13]);
        assert_eq!(pids(&descendants(&table(), 0)), [1, 10, 20, 11, 12, 21, 13]);
        assert_eq!(pids(&descendants(&table(), 99)), NONE);
    }

    #[test]
    fn ancestors_go_up_to_the_root_nearest_first() {
        assert_eq!(pids(&ancestors(&table(), 13)), [11, 10, 1]);
        assert_eq!(pids(&ancestors(&table(), 20)), [1]);
        assert_eq!(pids(&ancestors(&table(), 1)), NONE);
        assert_eq!(pids(&ancestors(&table(), 99)), NONE);
        // 30's parent was left out of the snapshot.
        assert_eq!(pids(&ancestors(&[p(1, 0, 1), p(30, 29, 30), p(31, 30, 30)], 31)), [30]);
    }

    #[test]
    fn ancestors_stop_at_a_loop() {
        // 5 and 6 are each other's parent, 7 its own; 8 is below the loop, not in it.
        let t = vec![p(5, 6, 5), p(6, 5, 5), p(7, 7, 7), p(8, 5, 5)];
        assert_eq!(pids(&ancestors(&t, 5)), [6]);
        assert_eq!(pids(&ancestors(&t, 6)), [5]);
        assert_eq!(pids(&ancestors(&t, 7)), NONE);
        assert_eq!(pids(&ancestors(&t, 8)), [5, 6]);
    }

    #[test]
    fn a_loop_ends_and_lists_each_once() {
        // A table read while pids were reused can say 5's parent is 6 and 6's is 5.
        let t = vec![p(5, 6, 5), p(6, 5, 5), p(7, 7, 7)];
        assert_eq!(pids(&descendants(&t, 5)), [6]);
        assert_eq!(pids(&descendants(&t, 6)), [5]);
        assert_eq!(pids(&descendants(&t, 7)), NONE);
        assert_eq!(pids(&children(&t, 7)), NONE);
    }

    #[test]
    fn a_group_crosses_the_tree() {
        assert_eq!(pids(&group(&table(), 10)), [10, 11, 12]);
        assert_eq!(pids(&group(&table(), 20)), [20, 21]);
        assert_eq!(pids(&group(&table(), 11)), NONE);
    }
}
