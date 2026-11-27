//! `t-batch-transfer-size.sh`.

use crate::harness::{Repo, Test, oid};

/// Commit `a.dat`, `b.dat`, and `c.dat` with `{prefix}-1` to `-3`, and
/// return their object IDs and sizes.
fn three_files(repo: &Repo, prefix: &str) -> Vec<(String, usize)> {
    repo.lfs(["track", "*.dat"]).ok();
    let mut objects = Vec::new();
    for (n, path) in ["a.dat", "b.dat", "c.dat"].into_iter().enumerate() {
        let contents = format!("{prefix}-{}", n + 1);
        repo.write(path, &contents);
        objects.push((oid(&contents), contents.len()));
    }
    repo.git(["add", ".gitattributes", "a.dat", "b.dat", "c.dat"])
        .ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    objects
}

const BATCH_OF_ONE: &str = "tq: sending batch of size 1";

#[test]
fn batch_storage_upload_with_small_batch_size() {
    let t = Test::new();
    let name = "batch-storage-upload-small-batch";
    t.remote(name);
    let repo = t.clone(name, "batch-storage-repo-upload");
    let objects = three_files(&repo, "storage-upload-batch");
    repo.git(["config", "--local", "lfs.transfer.batchSize", "1"])
        .ok();

    let run = repo
        .command("git")
        .args(["push", "origin", "main"])
        .env("GIT_TRACE", "1")
        .merged()
        .run()
        .ok();

    assert_eq!(run.count(BATCH_OF_ONE), 3, "{run}");
    let oids: Vec<&str> = objects.iter().map(|(o, _)| o.as_str()).collect();
    t.assert_server_objects(name, &oids, &[]);
}

#[test]
fn batch_storage_download_with_small_batch_size() {
    let t = Test::new();
    let name = "batch-storage-download-small-batch";
    t.remote(name);
    let repo = t.clone(name, "batch-storage-repo-download");
    let objects = three_files(&repo, "storage-download-batch");
    repo.git(["push", "origin", "main"]).ok();
    let oids: Vec<&str> = objects.iter().map(|(o, _)| o.as_str()).collect();
    t.assert_server_objects(name, &oids, &[]);
    t.git_config_global("lfs.transfer.batchSize", "1");

    let dir = format!("{name}-assert");
    let run = t
        .repo("")
        .command("git")
        .args(["clone", &t.remote_url(name), &dir])
        .env("GIT_TRACE", "1")
        .merged()
        .run()
        .ok();

    assert_eq!(run.count(BATCH_OF_ONE), 3, "{run}");
    let clone = t.repo(&dir);
    for (oid, size) in &objects {
        clone.assert_local_object(oid, *size);
    }
}
