//! `t-progress-meter.sh`.

use crate::harness::Test;

/// The meter counts every object and byte pushed.
#[test]
fn progress_meter_displays_positive_progress() {
    let t = Test::new();
    let name = "progress-meter";
    t.remote(name);
    let repo = t.clone(name, name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();

    for i in 1..=128 {
        repo.write(&format!("{i}.dat"), i.to_string());
    }
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "add many objects"]).ok();

    repo.command("git")
        .args(["push", "origin", "main"])
        .merged()
        .run()
        .ok()
        .has("Uploading LFS objects: 100% (128/128), 276 B");
}
