//! What one snapshot costs: `cargo run --release --example snapshot_cost [rounds]`.
//!
//! Its own CPU time, read from the table it measures, over `rounds` snapshots (default 200).

use std::time::{Duration, Instant};

fn own_cpu() -> Duration {
    kae_spectra_proc::process(std::process::id()).expect("read this process").and_then(|p| p.cpu_time).expect("this process's CPU time")
}

fn main() {
    let rounds: u32 = std::env::args().nth(1).map_or(200, |a| a.parse().expect("rounds is a number"));
    let (cpu0, wall0) = (own_cpu(), Instant::now());
    let mut last = Vec::new();
    for _ in 0..rounds {
        last = kae_spectra_proc::snapshot().expect("snapshot");
    }
    let (cpu, wall) = (own_cpu().saturating_sub(cpu0), wall0.elapsed());
    let full = last.iter().filter(|p| p.cpu_time.is_some()).count();
    let per = |d: Duration| d.as_secs_f64() * 1000.0 / f64::from(rounds.max(1));
    println!(
        "processes={} with_cpu_time={} cpu_ms_per_snapshot={:.3} wall_ms_per_snapshot={:.3} rounds={rounds}",
        last.len(),
        full,
        per(cpu),
        per(wall)
    );
}
