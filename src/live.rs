//! Live tests: the table read on this host, checked against what libc says about this process and
//! against children it starts.

use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use crate::sys::own;
use crate::{Process, children, descendants, group, process, snapshot};

/// Calls `f` until it gives a value, yielding between tries; panics after `cap`.
fn until<T>(what: &str, cap: Duration, mut f: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(start.elapsed() < cap, "{what}: not within {cap:?}");
        std::thread::yield_now();
    }
}

fn me() -> Process {
    process(std::process::id()).expect("read this process").expect("this process is in the table")
}

#[test]
fn finds_itself_with_the_ids_libc_gives() {
    let table = snapshot().unwrap();
    assert!(table.windows(2).all(|w| w[0].pid < w[1].pid), "pid order, each once");
    let pid = std::process::id();
    let me = table.iter().find(|p| p.pid == pid).expect("this process is in the snapshot");
    assert_eq!(me.ppid, own::ppid());
    assert_eq!(me.pgid, own::pgid());
    assert_eq!(me.uid, own::uid());
    assert!(me.rss_bytes.unwrap() > 0);
    assert!(me.cpu_time.is_some());
    let exe = std::env::current_exe().unwrap();
    let exe = exe.file_name().unwrap().to_string_lossy();
    assert!(!me.command.is_empty() && exe.starts_with(&me.command), "{:?} is a prefix of {exe:?}", me.command);
    assert!(table.len() > 1, "there is more than this process");
}

#[test]
fn process_agrees_with_the_snapshot_and_start_time_holds() {
    let a = me();
    let table = snapshot().unwrap();
    let b = me();
    let in_table = table.iter().find(|p| p.pid == a.pid).unwrap();
    assert_eq!((a.ppid, a.pgid, a.uid, &a.command), (in_table.ppid, in_table.pgid, in_table.uid, &in_table.command));
    assert_eq!(a.start_time, in_table.start_time);
    assert_eq!(a.start_time, b.start_time);
    assert!(a.start_time > Duration::ZERO);
}

#[test]
fn cpu_time_grows_with_work_and_matches_getrusage() {
    let (before, rusage_before) = (me().cpu_time.unwrap(), own::cpu_time());
    // Spin until getrusage says 300 ms more CPU were spent.
    let mut x = 0_u64;
    until("300 ms of CPU", Duration::from_secs(20), || {
        for i in 0..100_000 {
            x = std::hint::black_box(x.wrapping_mul(31).wrapping_add(i));
        }
        (own::cpu_time().saturating_sub(rusage_before) >= Duration::from_millis(300)).then_some(())
    });
    let (after, rusage_after) = (me().cpu_time.unwrap(), own::cpu_time());
    assert!(after > before, "{before:?} then {after:?}");
    // The same work through both: a unit error (Mach ticks read as nanoseconds, 125/3 off on Apple
    // Silicon; clock ticks read as seconds) is far outside this band.
    let (ours, theirs) = (after.saturating_sub(before).as_secs_f64(), rusage_after.saturating_sub(rusage_before).as_secs_f64());
    assert!((0.5..2.0).contains(&(ours / theirs)), "table said {ours} s, getrusage {theirs} s");
}

/// A shell in its own process group with a `sleep` below it, killed (the whole group) on drop.
struct Family {
    shell: Child,
}

impl Family {
    fn start() -> Self {
        let shell = Command::new("/bin/sh").args(["-c", "sleep 30 & wait"]).process_group(0).spawn().expect("start /bin/sh");
        Self { shell }
    }

    fn pid(&self) -> u32 {
        self.shell.id()
    }
}

impl Drop for Family {
    fn drop(&mut self) {
        own::kill_group(self.pid());
        let _ = self.shell.wait();
    }
}

#[test]
fn a_child_and_its_child_are_descendants_and_one_group() {
    let family = Family::start();
    let shell = family.pid();
    let (table, sleep) = until("the shell's sleep", Duration::from_secs(10), || {
        let table = snapshot().unwrap();
        let sleep = table.iter().find(|p| p.ppid == shell)?.clone();
        Some((table, sleep))
    });
    let me = std::process::id();
    let sh = table.iter().find(|p| p.pid == shell).unwrap();
    assert_eq!((sh.ppid, sh.pgid, sh.uid), (me, shell, own::uid()));
    assert_eq!((sleep.pgid, sleep.command.as_str()), (shell, "sleep"));
    assert!(children(&table, me).iter().any(|p| p.pid == shell));
    let below: Vec<u32> = descendants(&table, me).iter().map(|p| p.pid).collect();
    let (at_shell, at_sleep) = (below.iter().position(|&p| p == shell).unwrap(), below.iter().position(|&p| p == sleep.pid).unwrap());
    assert!(at_shell < at_sleep, "nearest first: {below:?}");
    let mut members: Vec<u32> = group(&table, shell).iter().map(|p| p.pid).collect();
    members.sort_unstable();
    let mut expected = vec![shell, sleep.pid];
    expected.sort_unstable();
    assert_eq!(members, expected);
    assert_eq!(process(sleep.pid).unwrap().map(|p| p.start_time), Some(sleep.start_time));
}

#[test]
fn a_process_that_exited_is_none() {
    let family = Family::start();
    let shell = family.pid();
    assert!(process(shell).unwrap().is_some());
    drop(family);
    // Reaped by `wait` in the drop: the pid names nothing until it is reused.
    let gone = process(shell).unwrap();
    assert!(gone.as_ref().is_none_or(|p| p.ppid != std::process::id()), "{gone:?}");
}

#[test]
fn no_process_has_pid_zero_or_the_largest_pid() {
    assert_eq!(process(0).unwrap(), None);
    assert_eq!(process(u32::MAX).unwrap(), None);
    assert!(snapshot().unwrap().iter().all(|p| p.pid != 0));
}

#[test]
fn other_users_processes_are_in_the_table() {
    // pid 1 (launchd, init) is root's on both platforms; its task info is refused to others on macOS.
    let table = snapshot().unwrap();
    let init = table.iter().find(|p| p.pid == 1).expect("pid 1 is in the table");
    assert_eq!((init.ppid, init.uid), (0, 0));
    assert_ne!(init.command, "");
    if cfg!(target_os = "macos") && own::uid() != 0 {
        assert_eq!((init.cpu_time, init.rss_bytes), (None, None));
    }
    assert_eq!(process(1).unwrap().map(|p| p.start_time), Some(init.start_time));
}
