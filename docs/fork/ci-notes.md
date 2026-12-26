# CI measurement notes

Traps when measuring or changing Fork CI, kept for when the same question comes up again.

- **Rerun timings.** GitHub can copy a successful job's original start and finish times into a job record created by a rerun. Use the original attempt for its queue time. For the merge gate, measure through the last required job to finish.
- **Reusing a test binary.** Check Cargo features first. The standalone Linux Compose test and the workspace select different dependency features, including `tokio/tracing` and `reqwest/system-proxy`, so both sets of artifacts are kept: the warm test drops from about 6 minutes to seconds for about 580 MiB more in the compressed Linux target. Include archive size and restore time in such a comparison.
- **Cache experiments.** Keep the deliberately failing assertion independent of the full suite, or an unrelated failure skips the negative control. When cached and cold runs disagree on test time, compare Cargo fingerprints and executable hashes: byte-identical binaries can take different times on different runners.
- **Rebalancing Playwright shards.** Compare the complete test-name sets. An unchanged shard shows the runner variation, which was over 6 minutes for the same 300 tests.
- **Linux deps timeout.** Check the last APT transfer before choosing a cache. Most sampled timeouts came while fetching indexes, where cached `.deb` files do not help.
- **Slow hosted macOS release build after a cache hit.** Compare the restored source SHA, fresh/dirty unit counts and runner core count with a completed build. In the `cargo-timings-aarch64-apple-darwin` report, read `UNIT_DATA` start and duration for `ide_host` and `openidea_lib` separately from the final binary link: the two compiling at the same time on the 3-core, 7 GiB runner nearly doubles Cargo time, which `.github/scripts/fork-rustc-serialize.sh` prevents.
