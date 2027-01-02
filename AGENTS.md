# kae-spectra-proc

The process table for macOS and Linux: pid, parent, process group, user, start time, CPU time, RSS and trees, from libproc and /proc.

## Rules

- Work on a branch and open a pull request. Never push to `main`.
- A check answers in under a second. Work grows with the change or the named target, never with the
  size of the repository.
- Never report success for work that didn't happen: a list that can't be read or a file of an unexpected
  shape is an `Error`, never a short table. Only a process that exits mid-read, or whose files are
  refused, is left out of a snapshot (README). A number the system doesn't give is `None`, and `Process::reading`
  says why.
- A new dependency needs a reason: `default-features = false`, only the features used, one version
  of every crate (`deny.toml`).
- `unsafe` only in `src/sys.rs`, the FFI, each block with a `SAFETY:` comment; the crate denies it
  everywhere else.
- What the kernel gives is read with checked math (`#![deny(clippy::arithmetic_side_effects)]`) by
  pure parsers that compile and are tested on every platform: `src/procfs.rs`, `src/kinfo.rs`,
  `src/convert.rs`. Only the glue is gated by `target_os`.
- Unit tests live in the module; `src/live.rs` reads this host's table and checks it against libc and
  children it starts. Tests write only under `CARGO_TARGET_TMPDIR` and leave no process behind.
- A number in the README names the machine, the date and the command that reproduces it.

## Validate

```bash
cargo fmt --check && cargo lint && cargo t && cargo test --doc
cargo clippy --all-targets --target x86_64-unknown-linux-gnu -- -D warnings  # on a Mac: the Linux glue
```

CI runs on Linux only and lints the macOS glue with `--target aarch64-apple-darwin`. `mek/pull-request.js` asks for
the tests on Linux and on the owner's Mac; the Mac job is advisory, and has no answer while no Mac runner takes
jobs. Unless mek's check shows it passed, run the tests on a Mac by hand for a change to `src/darwin.rs`,
`src/sys.rs` or `src/kinfo.rs`.

The library is built with the Rust in `rust-toolchain.toml` and promises an older one, `rust-version`, for apps on Rune's
version. CI compiles it with that one too (`cargo +1.99.1 check`): use nothing newer.

CI also runs `cargo deny`, repo-rules (`repo-rules.toml`), lock-rules, `cargo shear`, actionlint, zizmor,
shellcheck and typos, and on a pull request nagz: clippy's lints on what the change adds, advisory (clippy
decides). `ci` is the one check to require. `ci/tools.txt` and `ci/tools.sha256` pin repo-rules, lock-rules,
nagz and release-plan, released binaries that `scripts/pinned-binary.sh` downloads and checks; they are copied
from the template, so a bump is made there and copied out, never here.

## Main is red

The run summary lists the merges it covers. Run the failed test alone at a commit in that range
until you find the one that broke it, then fix forward:

```bash
gh workflow run ci.yml -f job=rust -f ref=<full sha> -f test='test(=name)'
```

## Map

- `src/lib.rs`: `Process`, `Reading`, `snapshot`, `process`; `src/tree.rs`: `ancestors`, `children`, `descendants`, `group`.
- `src/rate.rs`: `cpu_rates`, CPU use between two snapshots.
- `src/darwin.rs`, `src/linux.rs`: the table on each platform; `src/sys.rs`: the system calls.
- `src/kinfo.rs`, `src/procfs.rs`, `src/convert.rs`: parsers and units.
- `examples/snapshot_cost.rs`: what a snapshot and one `process(pid)` cost (README).
- `mek/pull-request.js`: what [mek](https://github.com/tinkworks/mek) checks on a pull request, beside `ci.yml`.
