//! What reading the table costs on this host: `cargo run --release --example snapshot_cost [rounds]`.
//!
//! Its own CPU time and wall time, over `rounds` snapshots (default 200) and 100 times as many reads
//! of one process: itself, and pid 1, which macOS refuses in part to all but root. The CPU time is read from the table it measures; on Linux it counts in
//! clock ticks (10 ms at the usual 100 a second), so use enough rounds for a second or more.

use std::time::{Duration, Instant};

fn own_cpu() -> Duration {
    kae_spectra_proc::process(std::process::id()).expect("read this process").and_then(|p| p.cpu_time).expect("this process's CPU time")
}

/// CPU and wall time of one call of `f`, in microseconds, over `calls` of them.
fn cost(calls: u32, mut f: impl FnMut()) -> (f64, f64) {
    let (cpu, wall) = (own_cpu(), Instant::now());
    for _ in 0..calls {
        f();
    }
    let (cpu, wall) = (own_cpu().saturating_sub(cpu), wall.elapsed());
    let per = |d: Duration| d.as_secs_f64() * 1e6 / f64::from(calls);
    (per(cpu), per(wall))
}

fn main() {
    let rounds: u32 = std::env::args().nth(1).map_or(200, |a| a.parse().expect("rounds is a number")).max(1);
    let mut last = Vec::new();
    let (cpu, wall) = cost(rounds, || last = kae_spectra_proc::snapshot().expect("snapshot"));
    println!(
        "snapshot: os={} arch={} processes={} with_cpu_time={} cpu_ms={:.3} wall_ms={:.3} rounds={rounds}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        last.len(),
        last.iter().filter(|p| p.cpu_time.is_some()).count(),
        cpu / 1000.0,
        wall / 1000.0
    );
    let calls = rounds.saturating_mul(100);
    for (name, pid) in [("itself", std::process::id()), ("pid 1", 1)] {
        // On Linux pid 1 can be an error, `hidepid`'s refusal: that has a cost too.
        let read = kae_spectra_proc::process(pid).map(|p| p.map(|p| p.reading));
        let (cpu, wall) = cost(calls, || drop(std::hint::black_box(kae_spectra_proc::process(pid))));
        println!("process ({name}): {read:?} cpu_us={cpu:.2} wall_us={wall:.2} calls={calls}");
    }
}
