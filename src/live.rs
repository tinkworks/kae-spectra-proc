//! Live tests: the table read on this host, checked against what libc says about this process and
//! against children it starts.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::sys::{exists, own};
use crate::{Process, Reading, ancestors, children, descendants, group, process, snapshot};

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
    assert_eq!(me.reading, Reading::Full);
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

#[test]
fn the_cpu_time_of_ended_children_and_theirs_matches_getrusage() {
    // Each round, a shell that only waits for a second one, which does the work and ends.
    let script = "/bin/sh -c 'i=0; while [ $i -lt 20000 ]; do i=$((i+1)); done'; :";
    let first = own::reaped_cpu_time();
    until("300 ms of children's CPU", Duration::from_secs(20), || {
        assert!(Command::new("/bin/sh").args(["-c", script]).status().expect("start /bin/sh").success());
        (own::reaped_cpu_time().saturating_sub(first) >= Duration::from_millis(300)).then_some(())
    });
    // Other tests of this process may wait for children too, so ours is read between two of theirs. Linux
    // counts in clock ticks.
    let tick = Duration::from_millis(20);
    let (low, ours, high) = (own::reaped_cpu_time(), me().reaped_cpu_time.unwrap(), own::reaped_cpu_time());
    assert!(low <= ours + tick && ours <= high + tick, "table said {ours:?}, getrusage {low:?} then {high:?}");
}

/// `exec` keeps the pid, the start time and the CPU time. On macOS alone it drops that of the ended children.
#[test]
fn exec_keeps_the_cpu_time_of_ended_children_on_linux_and_drops_it_on_macos() {
    // The shell that is told a line replaces itself with one that waits for another. Its child works once, so
    // for much longer than a clock tick: Linux rounds user and system time down to 10 ms each.
    let work = "/bin/sh -c 'i=0; while [ $i -lt 200000 ]; do i=$((i+1)); done'";
    let script = format!("{work}; read line; exec /bin/sh -c 'echo; read line'");
    let mut shell =
        Command::new("/bin/sh").args(["-c", &script]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("start /bin/sh");
    let read = || process(shell.id()).unwrap().expect("it waits for a line");
    let before =
        until("its child's CPU time", Duration::from_secs(20), || Some(read()).filter(|p| p.reaped_cpu_time > Some(Duration::ZERO)));
    let mut stdin = shell.stdin.take().expect("stdin is a pipe");
    let mut out = BufReader::new(shell.stdout.take().expect("stdout is a pipe"));
    writeln!(stdin, "go").expect("tell it");
    out.read_line(&mut String::new()).expect("the new shell says it is there");
    let after = process(shell.id()).unwrap().expect("it waits for a line");
    drop(stdin);
    shell.wait().unwrap();
    assert_eq!((after.pid, after.start_time), (before.pid, before.start_time));
    assert!(after.cpu_time >= before.cpu_time, "{before:?} then {after:?}");
    let kept = if cfg!(target_os = "macos") { Some(Duration::ZERO) } else { before.reaped_cpu_time };
    assert_eq!(after.reaped_cpu_time, kept);
}

/// A shell in its own process group with a second shell below it, killed (the whole group) on drop.
///
/// The second one waits for a line on the first one's stdin, a pipe this process holds: if this process
/// dies without the drop, the pipe closes and both shells end.
struct Family {
    shell: Child,
    /// The second shell's pid, as it said itself: by then it runs, and has started nothing.
    inner: u32,
}

impl Family {
    fn start() -> Self {
        // `<&3` because a shell gives a background command /dev/null as its stdin.
        let script = "exec 3<&0; /bin/sh -c 'echo $$; read line <&3' & wait";
        let shell = Command::new("/bin/sh")
            .args(["-c", script])
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start /bin/sh");
        // From here on a panic kills the group.
        let mut family = Self { shell, inner: 0 };
        let mut out = BufReader::new(family.shell.stdout.take().expect("stdout is a pipe"));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = tx.send(out.read_line(&mut line).map(|_| line));
        });
        let line = rx.recv_timeout(Duration::from_secs(10)).expect("the second shell says its pid in time").expect("read its pid");
        family.inner = line.trim().parse().expect("a pid");
        family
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
    let (me, shell) = (std::process::id(), family.pid());
    let table = snapshot().unwrap();
    let find = |pid: u32| table.iter().find(|p| p.pid == pid).unwrap();
    let (sh, inner) = (find(shell), find(family.inner));
    assert_eq!((sh.ppid, sh.pgid, sh.uid), (me, shell, own::uid()));
    assert_eq!((inner.ppid, inner.pgid, inner.uid), (shell, shell, own::uid()));
    assert!(children(&table, me).iter().any(|p| p.pid == shell));
    let below: Vec<u32> = descendants(&table, me).iter().map(|p| p.pid).collect();
    let at = |pid: u32| below.iter().position(|&p| p == pid).unwrap();
    assert!(at(shell) < at(inner.pid), "nearest first: {below:?}");
    let above: Vec<u32> = ancestors(&table, inner.pid).iter().map(|p| p.pid).collect();
    assert_eq!(above[..2], [shell, me], "nearest first: {above:?}");
    let mut members: Vec<u32> = group(&table, shell).iter().map(|p| p.pid).collect();
    members.sort_unstable();
    let mut expected = vec![shell, inner.pid];
    expected.sort_unstable();
    assert_eq!(members, expected);
    assert_eq!(process(inner.pid).unwrap().map(|p| p.start_time), Some(inner.start_time));
}

#[test]
fn a_zombie_says_so_until_it_is_reaped() {
    let mut child = Command::new("/bin/sh").args(["-c", "read line"]).stdin(Stdio::piped()).spawn().expect("start /bin/sh");
    let pid = child.id();
    let running = process(pid).unwrap().expect("it waits for a line");
    assert_eq!(running.reading, Reading::Full);
    drop(child.stdin.take());
    // It can't leave the table before `wait` below, so it becomes a zombie and stays one.
    let zombie = until("the child's exit", Duration::from_secs(10), || {
        let p = process(pid).unwrap().expect("not reaped yet");
        (p.reading == Reading::Zombie).then_some(p)
    });
    // On macOS the task info gave the first start time and the record this one.
    assert_eq!((zombie.pid, zombie.ppid, zombie.start_time), (pid, std::process::id(), running.start_time));
    if cfg!(target_os = "macos") {
        assert_eq!((zombie.cpu_time, zombie.reaped_cpu_time, zombie.rss_bytes), (None, None, None));
    } else {
        assert_eq!((zombie.cpu_time.is_some(), zombie.rss_bytes), (true, Some(0)));
    }
    let table = snapshot().unwrap();
    assert_eq!(table.iter().find(|p| p.pid == pid).map(|p| p.reading), Some(Reading::Zombie));
    // Later too, when it is marked a zombie and no longer only on the way there.
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(20) {
        assert_eq!(process(pid).unwrap().map(|p| p.reading), Some(Reading::Zombie));
    }
    child.wait().unwrap();
    let gone = process(pid).unwrap();
    assert!(gone.as_ref().is_none_or(|p| p.start_time != zombie.start_time), "{gone:?}");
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
fn no_process_has_pid_zero_or_a_negative_pid() {
    assert_eq!(process(0).unwrap(), None);
    for negative in [-1_i32, -4242, i32::MIN] {
        assert_eq!(process(negative.cast_unsigned()).unwrap(), None);
        assert!(!exists(negative.cast_unsigned()));
    }
    assert_eq!(process(i32::MAX.cast_unsigned()).unwrap(), None);
    assert!(!exists(0));
    assert!(snapshot().unwrap().iter().all(|p| p.pid != 0));
}

#[cfg(target_os = "macos")]
#[test]
fn other_users_processes_are_in_the_table_and_say_they_are_refused() {
    // pid 1, launchd, is root's.
    let table = snapshot().unwrap();
    let init = table.iter().find(|p| p.pid == 1).expect("pid 1 is in the table");
    assert_eq!((init.ppid, init.uid), (0, 0));
    assert_ne!(init.command, "");
    assert_eq!(init.reading, if own::uid() == 0 { Reading::Full } else { Reading::Refused });
    assert_eq!(process(1).unwrap().map(|p| (p.start_time, p.reading)), Some((init.start_time, init.reading)));
    assert!(exists(1), "whoever's it is");
}

#[cfg(target_os = "linux")]
#[test]
fn pid_1_is_read_or_refused_as_its_files_are() {
    let table = snapshot().unwrap();
    let init = table.iter().find(|p| p.pid == 1);
    assert!(exists(1), "whoever's it is");
    let status = match std::fs::read_to_string("/proc/1/status") {
        Ok(status) => status,
        Err(e) => {
            // `hidepid`.
            assert!(init.is_none(), "{e}, but in the table: {init:?}");
            assert!(matches!(process(1), Err(crate::Error::Refused { pid: 1 })), "{e}");
            return;
        }
    };
    // A container's pid 1 can be any user's.
    let uid = status.lines().find_map(|l| l.strip_prefix("Uid:")).and_then(|l| l.split_whitespace().next()).expect("a Uid line");
    let init = init.expect("pid 1 is in the table");
    assert_eq!((init.ppid, init.uid.to_string().as_str()), (0, uid));
    assert_ne!(init.command, "");
    assert_eq!(process(1).unwrap().map(|p| p.start_time), Some(init.start_time));
}

#[test]
fn a_number_is_missing_only_with_a_reason() {
    for p in snapshot().unwrap() {
        assert!(p.reading != Reading::Full || (p.cpu_time.is_some() && p.reaped_cpu_time.is_some() && p.rss_bytes.is_some()), "{p:?}");
    }
}
