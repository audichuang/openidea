//! Fork Git Log timing kept out of upstream's log tests: run by hand with `--ignored`.
#![cfg(unix)]

use ide_vcs::{LogQuery, Repo};
use std::path::Path;
use std::time::{Duration, Instant};

/// `FH_REPO=<repo> FH_PATH=<file>`: how long commit details and a one-commit query take
/// while the file's history loads cold (medians of 5).
#[test]
#[ignore]
fn measure_queries_during_a_cold_file_history() {
    let (Ok(root), Ok(path)) = (std::env::var("FH_REPO"), std::env::var("FH_PATH")) else { return };
    let mut waits = Vec::new();
    let mut walks = Vec::new();
    for _ in 0..5 {
        let cache = tempfile::tempdir().unwrap();
        let repo = Repo::discover(Path::new(&root)).unwrap().unwrap();
        repo.enable_log_index(cache.path());
        let (repo, path) = (&repo, &path);
        std::thread::scope(|scope| {
            let started = Instant::now();
            let walk = scope.spawn(move || {
                let query = LogQuery {
                    path: Some(path.clone().into()),
                    follow: true,
                    summary_only: true,
                    ..Default::default()
                };
                repo.log(&query).unwrap();
                started.elapsed()
            });
            std::thread::sleep(Duration::from_millis(100));
            let asked = Instant::now();
            repo.log_details("HEAD~3").unwrap();
            repo.log(&LogQuery { branch: Some("HEAD~5".into()), limit: 1, ..Default::default() }).unwrap();
            waits.push(asked.elapsed().as_secs_f64() * 1000.0);
            walks.push(walk.join().unwrap().as_secs_f64() * 1000.0);
        });
    }
    waits.sort_by(f64::total_cmp);
    walks.sort_by(f64::total_cmp);
    println!("queries {:.0}ms (all {waits:.0?}), history {:.0}ms", waits[2], walks[2]);
}
