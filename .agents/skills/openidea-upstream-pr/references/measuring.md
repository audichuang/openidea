# Measuring

## Rules for every A/B

- **A/A control**: build every bundle or binary from one pinned upstream sha before the loop, with `main` built twice. Never read the moving `origin/main` inside the loop. Rotate the order each round and note any other load on the machine. Copy a binary out only after its build exited 0, and log its sha256 with each result: two arms with one hash measured the same build.
- **Prove the fixture reaches the changed path** before timing it, with a counter, a log line or a mutation that makes the run fail. A flat result from a fixture that never gets there looks like "no gain".
- **Judging noisy numbers**: count, per metric, the rounds where the PR is strictly the worst of the three. With two identical arms that is about 2 of 6 by chance, and only 5–6 of 6 means worse. For a whole-workload A/B, a row counts as unchanged when the branch sits within the two `main` copies. A third arm, `main` with one behaviour-free line in the changed function, shows how much a different build alone moves the timings.
- **A cell where the branch looks worse than `main`**: before writing it, measure both in one script under the same load and sample count, alternating `main` and the branch, and give both side by side.
- **A gap near 1%** needs more than a cross-binary A/B: copy `main`'s path into a temporary test in the branch, alternate it with the new path for at least 30 pairs, and report the paired difference ± 95% CI. Fix the stop rule (load gate, which runs count) before running; rerunning until a run looks fine does not count.
- **A row that splits into a fast and a slow mode**: count each arm's runs per mode and compare within a mode before calling it worse, then find the mode's cause. On ttnas, whose root disk is often busy, work that ends in an fsync took about 100 ms per fsync in whole runs of every arm; `TMPDIR=/dev/shm` removed the slow mode, and the body says so.

## Frontend

- **Headless Chromium**: `pnpm perf --only <id>` runs 1 warmup and 3 runs by default (`--runs`, `--warmup`). `--profile --unminified` gives a CPU profile with readable function names. Results go to `target/perf/report.json`, and the body quotes its rows (median). Add a new scenario as the PR's first commit, so that "before" = `origin/main` + scenario.
- **Local E2E under `heavy`**: start Vite yourself on `OPENIDEA_E2E_PORT` first, because time queued for a `heavy` slot counts against Playwright's 60 s `webServer` start timeout. Stop it by the PID `lsof -t -iTCP:<port> -sTCP:LISTEN` reports: killing the `pnpm exec vite` wrapper leaves its node child on the port, serving files from before your edits.
- **DOM benchmarks you write yourself**: force GC between cycles (live `Range`s from a synchronous loop are never collected and slow every later mutation), run each variant in its own browser process, and time the operation also without a layout just before it, since an `offsetHeight` between steps hides a forced layout.
- **A probe that times the work after a keystroke** types inside a comment: an insert elsewhere can make a syntax error that sends the branch down its error path and hides the gain.
- **jsdom timings only point at a suspect**: one read 140 ms per key where the app on macOS took 15–17 ms. Measure `main` in the app before choosing a topic.
- **Other work on the Mac mini skews frame timings.** Check `heavy status` before a frame-timing run, and when one run comes out much worse, look in Loki (`{job="heavy",host="macmini"}`) for a build that overlapped it. The load average does not tell.

### Real WebKit, in the dev app

Run the A/B in one session: launch `pnpm dev:app` from the `up/` worktree as `fork-verify` describes, swap only the changed file between `git show origin/main:<path>` and the PR version, and let hot reload pick it up. Never swap files in a worktree a worker is still writing to; wait for its final report or use a second worktree. Commit your edits first: swapping back with `git checkout HEAD -- <files>` drops uncommitted ones. Alternate main/PR at least twice. Drive the workload through `window.__openideaPerf` with `.agents/skills/fork-verify/scripts/bridge-js.mjs <port> <window> '<js>'`. Example scripts: `.agent-work/ui-perf-fixes/upstream/U8v2/webkit/` (`ab.sh`, `measure.js`, `notes.md`).

- **Drive the copy the app uses.** A hot-reloaded module is imported as `<path>?t=<timestamp>`, so a bare `import("/src/…")` from the bridge gets a second instance with its own zustand store, and `main` and the branch look the same. Get the URL from an importer's transformed source, e.g. `(await (await fetch('/src/features/vcs/branchOps.ts')).text()).match(/"([^"]*logStore\.ts[^"]*)"/)[1]`.
- **Check which version is served before each arm**: `fetch` that URL and look for the changed line. After `git checkout` swaps a file back, Vite can keep serving the old source until the file is touched. If it still does, stop the app and launch `pnpm dev:app` again: file watching on the Mac mini can lag minutes, and with only frontend files changed the relaunch builds no Rust.
- **Keep each bridge call short.** A script that outlives the bridge's timeout keeps running in the webview, and every later bridge call times out until it ends.

### Dropped file-watch events in the app

Pause your own app with `kill -STOP <pid>` while the files are written and `kill -CONT` it afterwards; FSEvents then drops the events, the open file's included. Unpaused bursts of 300,000 files never covered the open file's own event, so `main` and the fix looked the same.

### Playwright timing, flake fixes and perf specs

- **The shared ubuntu host can't decide them**: the same change went from 0 of 20 failures to 16 of 20 between two batches there. Use GitHub runners. With the coordinator's approval, push a temporary `exp/*` branch to the fork with one `push`-triggered workflow (the fork's `CI` is disabled). In each job alternate which variant goes first, delete `node_modules/.vite` before every run, use `--retries=0` and print one `RESULT` line per run with exit code, durations and failure kind. Save the logs by job id, then delete the branch and the run. A `#` after a space in a YAML job name starts a comment.
- **An E2E perf spec with a ratio threshold** (`paneHighlightDrag.spec.ts`, compared in the `webkit` project only) depends on what runs beside it on the other Playwright worker, and a spec added to the same project sorts by file name, which changes that. Measure `main` and the branch interleaved on GitHub-hosted runners in three setups: the spec alone with one worker; `--workers 2` beside the tests the failing shard ran next to it; and that plus the branch's new specs. Only the third shows the scheduling effect. Read who overlapped which phase from each result's `startTime` and `duration` in the JSON reporter before blaming the patch.
- **When only the scheduling moved it**, offer renaming the new spec to sort after the perf one as the maintainer's call rather than pushing it, since sorting around a perf guard reads as dodging it.
- **Its frame times snap to the 60 Hz vsync**: every frame of a healthy drag reads 16.7 ms, so a median near 33 ms means half its frames missed a vsync, which is runner load rather than a slowdown in the code. Read the medians and samples from the `drag-frame-medians.json` attachment in the shard's `playwright-report-<n>` artifact, and repeat the spec with one worker in the Playwright container that `.github/workflows/fork-ci.yml` on `fork/develop` names, with `--cpus 2`, before suspecting the code.

### Vitest A/B

Pass `--no-fsModuleCache` when comparing two versions of a source file. Vitest 5 keeps transformed modules on disk by default, and `--no-cache` turns off only the test-order cache.

## Rust and the backend

### Benchmarks

Run cargo and criterion through `rust-remote` (machine rule), one at a time per checkout: two at once overwrite each other's build output there and fail with `could not write output`.

- **Data a test reads** (fixture repositories, case lists) goes under the synced checkout's `target/`, which the sync keeps, and is read through `CARGO_MANIFEST_DIR`.
- **Pin cores and interleave the variants**, e.g. `rust-remote bench --config 'target.x86_64-unknown-linux-gnu.runner=["taskset","-c","4-7"]' -p <crate> --bench <bench> -- <filter>`.
- **The host runs other jobs.** Build first (`rust-remote bench --no-run …`), wait until the 1-minute load is under 1 (`ssh ubuntu 'awk "{exit !(\$1 < 1.0)}" /proc/loadavg'`), log `uptime` before and after each run, rotate the order of the variants per round, and drop rounds whose load rose (state it). Keep the load gate in a script file that logs the load it saw: a gate quoted through `ssh` can fail silently.
- **mbx reuses one bench binary path per crate**, so read symbols (`nm -S -C`) right after each variant's build. `perf stat` is not available there (paranoid 4, no sudo).
- **Run each micro-benchmark in its own process**: a timing that ran after another one in the same test binary came out 10% slower, and alone it matched `main`.
- **Peak allocations**: copy the counting allocator of `ide-search`'s `bounded_memory` test into a temporary test file and leave it out of the commit. `Vec::new()` gives each kept one-item result 4 slots, which that test catches.
- **Memory of two binaries on Linux**: RSS includes the program's own mapped pages, and one binary differed by 10 MB between runs (14241). Compare `RssAnon` from `/proc/<pid>/status` after `malloc_trim(0)`, and run the same binary twice to know the noise (4 MB there).
- **After a change made to save memory, time an ordinary project again.** One lock around the ignore rules for a whole search fixed the memory and made ordinary searches 40% slower (38 to 53–55 ms). Sharing only the compiled matchers and cloning them per thread kept both.
- **A rewrite that claims identical output**: put the differential test (old vs new, with adjacency and boundary cases in the generator) in the crate's tests.
- **Durable writes**: check the filesystem backing both the fixture and the actual data directory, and keep a disk-backed measurement on each platform. A tmpfs control isolates other work but can hide the cost of `fsync` itself. Measure an `fsync` both right after the write and past the OS writeback expiry (30 s by default on Linux), since it is much cheaper once writeback has written the file, and say which side each number is.

### Backend memory growth on macOS

glibc hides it: rebuilds that level off on Linux kept growing `phys_footprint` on macOS, all of it `Malloc Large (empty)` in `vmmap`, freed large blocks kept dirty. `ide_core::memory::release_free_pages` left it unchanged, so the fix is fewer large temporary buffers (stream them, size them up front), not a page release.

- Measure on the Mac. Build the crate's test binary in release, locally under `heavy`; no crate sets a global allocator, so it uses the system allocator like the app.
- Run the workload N times per process, alternating `main` and the branch over at least 5 runs.
- Count only processes that belong to the app, and list each pid with its name and MB: "started after the app" also picked up the user's shell and Safari's WebKit processes.
- Read `footprint <pid>` and `vmmap --summary <pid>` before and after.

### Running tests on ubuntu

- **Environment through `rust-remote`**: `--config 'env.NAME="<value>"'` sets a variable for the remote cargo run (cargo's `[env]` config), so tests gated on variables run without `ssh`, such as `ide-lsp`'s `real_servers` tests with `OPENIDEA_TEST_JDTLS` and `OPENIDEA_TEST_GRADLE_HOME`.
- **`ide-vfs` watcher tests that fail on `main` too**: the 128 inotify instances run out and the tests fall back to polling. Count the instances before blaming the branch: `openidea-server --daemon` processes left by `ide-host` test runs (parent 1, socket under `/tmp/.tmp*`) hold 4 each. Stop only the ones whose executable lies under your own checkout's target hash (`readlink /proc/<pid>/exe`); the rest belong to other sessions.

### Real Gradle in Rust tests

`ide-build`'s Gradle tests and `ide-host`'s `java_build` need `JAVA_HOME` and `OPENIDEA_TEST_GRADLE` (or `gradle` on `PATH`) and pass silently without them; GitHub's runners have both, so CI runs them. The ubuntu host has no `gradle` on `PATH`.

Build with `rust-remote test -p <crate> --no-run`, then run `cargo test` over `ssh ubuntu` in `~/build/<worktree>` with the `PATH` `rust-remote` sets and `OPENIDEA_TEST_GRADLE=$(ls -d ~/.gradle/wrapper/dists/gradle-<v>-bin/*/gradle-<v>)/bin/gradle` (8.5, 9.4.1 and 9.8.2 are unpacked there; 8.8 is in `~/gradle-dl/gradle-8.8`). After reverting a mutation the test binary there can stay stale: check the build log says `Compiling <crate>`, else `touch` the reverted files on the host. The same happens to files swapped in with `git archive` or `cp -p`, which keep old timestamps.

### Real jdtls in Rust tests

Write an `#[ignore]` probe on `ide-host`'s `language_smoke` harness and keep it out of the commit (example: `.agent-work/upstream-steward/up-archive-jdtls-route/real-jdtls-probe.diff`). Build with `rust-remote test -p ide-host --test language_smoke --no-run`, then run the binary over `ssh ubuntu` with `CARGO_MANIFEST_DIR` set to the crate (ttnas has no jdtls).

- jdtls is a `fallback` server, so it serves a file only once java-analyzer is missing or disabled. Set `languageServers.java-analyzer.enabled` to `false` as `Smoke::open` does, since taking it out of `PATH` is not enough, and say in the evidence that it was disabled, not missing.
- To run a smoke test on ubuntu with a java-analyzer you built, give it its own `HOME` whose `.local/bin` links to that build; with only `PATH` changed the installed one still runs. A patch applied on the host is overwritten by the next `rust-remote` sync, so apply it again, and judge by the `passed` count, not the exit code.
- Before timing java-analyzer, compare `java-analyzer --version` with `gh release view -R l0ng-ai/java-analyzer`: an old install measures work already fixed.
- A worktree's dev app starts with an empty data directory, so java-analyzer is missing and a Java run or debug check silently goes through the machine's own jdtls. Before taking evidence, install it (`commands.toolsInstall("java-analyzer", …)`), restart the servers (`lspRestart`) and check that `commands.javaDebugAdapter(<module>)` returns `java-analyzer`. To see what someone without jdtls gets, also set `languageServers.jdtls` to `{"enabled": false}`.
- Under load (about 20 and up on ubuntu), `workspace/symbol` hits `ide-lsp`'s 10 s `DEFAULT_TIMEOUT` and the class comes back `NotFound` on both sides: a step taking about 10000 ms is a timeout, not a result, so drop that run.
- Take timings on the Mac mini under `heavy` at a 1-minute load below 8, alternating the base and branch binaries. Built locally, `cargo test --no-run` leaves `language_smoke` in `target/debug/build/ide-host/<hash>/out/`, not `deps/`: copy it from the `Executable` line.

### jdtls import time, heap or navigation without the app or Rust

Drive the pinned jdtls (`.github/tool-versions.env`) on ubuntu with a small LSP client over stdio, with the JVM options of `ide-sdk`'s `DEFAULT_VM_ARGS` and the settings from `languages/java.toml`.

- jdtls 1.63 needs Java 25 (mise's `temurin-25`). On Java 21 it prints only "An error has occurred. See the log file" on stdout, and the log shows `osgi.ee` JavaSE 25 unresolved.
- After `ServiceReady`, jdtls walks the tree again (`Refreshing workspace`, then `Building`): read the peak heap only once those have finished.
