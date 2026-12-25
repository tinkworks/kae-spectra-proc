// What mek (tinkworks/mek) checks on a pull request to tinkworks/kae-spectra-proc, beside .github/workflows/ci.yml.
// Shadow only: mek posts these checks and nothing requires them; ci.yml's checks stay the required
// ones (tinkworks/mek#49, #50).
//
// mek runs this file on the files as they would be after the merge: as the pull request leaves it for a
// branch of this repository, as it is on the default branch for a fork, which never gets a machine.

await Promise.all([
  // Compiles nothing.
  repoRules(),
  lockRules(),
  // Every test, src/live.rs among them, on mek's Linux machine. `test` runs the whole workspace by itself;
  // its `workspace` option is a directory.
  test(),
  // The same on the owner's Mac. Advisory: a Mac's runner takes no jobs unless it is started with
  // `--host-network` (mek's docs/runners.md), and with no runner the job has no answer and shows as failed.
  test({ on: "mac", advisory: true }),
]);
