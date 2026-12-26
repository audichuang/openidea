# CI measurement notes and history

CI measurement notes and history kept for when the same question comes up again.

- GitHub can copy a successful job's original start and finish times into a job record created by a rerun (46613834261). Use the original attempt for its queue time. For the merge gate, measure through the last required job to finish.
- Check Cargo features before reusing a test binary. The standalone Linux Compose test and the workspace select different dependency features, including `tokio/tracing` and `reqwest/system-proxy`. Keeping both sets of artifacts cut the warm test from 5:55 to 0:07 and added 579 MiB to the compressed Linux target (#639). Include archive size and restore time in the comparison.
- Keep a cache experiment's deliberately failing assertion independent of the full suite. In run 46643332877, the restored target ran the changed test, then an unrelated failure skipped the negative control. Compare Cargo fingerprints and executable hashes when cached and cold runs disagree on test time. In #634, six test binaries were byte-identical while their runners reported different durations.
- When rebalancing Playwright shards, compare the complete test-name sets. An unchanged shard can expose runner variation. Shard 4 ran the same 300 tests in both 46657537391 and 46657548981, yet its job times differed by 6:40.
- For a Linux deps timeout, check the last APT transfer before choosing a cache. Four of the six timeouts sampled for #649 occurred while fetching indexes. Cached `.deb` files could only help the other two.
- Window groups before 2026-12-02: the fork kept its own native tabs by committing a `revert(macos)` of upstream's window-group commits on each new base (simple fullscreen l0ng-ai/openidea#1218 on v0.1.36, native tabs #2123 on v0.1.39, parallel close #5882 on v0.1.52, background-tab unloading #7060).
